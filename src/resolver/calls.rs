//! What each call of a file refers to.

use super::*;

/// What the resolver knows about the whole repo before it looks at the calls of a file.
pub(super) struct Repo<'a> {
    pub(super) file_by_id: &'a HashMap<i64, &'a FileRecord>,
    pub(super) sym_by_id: &'a SymById<'a>,
    pub(super) sym_by_file_qname: &'a SymByFileQname<'a>,
    pub(super) syms_by_name: &'a SymsByName<'a>,
    pub(super) syms_by_file_name: &'a SymsByFileName<'a>,
    pub(super) escaping_by_file_name: &'a SymsByFileName<'a>,
    pub(super) nested_by_file: &'a SymsByFile<'a>,
    pub(super) syms_by_type_method: &'a SymsByTypeMethod<'a>,
    pub(super) methods_by_class_id: &'a HashMap<(i64, &'a str), Vec<&'a ResolverSymbol>>,
    pub(super) path_to_id: &'a HashMap<&'a str, i64>,
    pub(super) path_rank: &'a crate::graph::IdMap<u32>,
    pub(super) stem_to_ids: &'a HashMap<&'a str, Vec<i64>>,
    pub(super) all_path_segments: &'a HashSet<&'a str>,
    pub(super) known_class_names: &'a HashSet<&'a str>,
    pub(super) nested_name_counts: &'a HashMap<&'a str, usize>,
    pub(super) common_ignored: &'a HashSet<&'static str>,
    // Classes
    pub(super) supertypes_by_class: &'a HashMap<&'a str, Vec<&'a str>>,
    pub(super) subclasses_by_base: &'a HashMap<&'a str, Vec<&'a str>>,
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
    pub(super) fn_return_owner_conflicts: &'a HashSet<(&'a str, &'a str)>,
    pub(super) fn_return_types_by_name: &'a HashMap<&'a str, Vec<(i64, &'a str)>>,
    pub(super) free_fn_return_types_by_name: &'a HashMap<&'a str, Vec<(i64, &'a str)>>,
    pub(super) returns_receiver: &'a HashSet<(&'a str, &'a str)>,
    // Imports
    pub(super) imported_files: &'a HashMap<i64, HashSet<i64>>,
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
    pub(super) go_pkg_import_bindings: &'a HashMap<i64, HashMap<String, Vec<i64>>>,
    pub(super) go_external_pkg_bindings: &'a HashMap<i64, NameSet>,
    pub(super) go_pkg_files_by_dir: &'a HashMap<&'a str, Vec<i64>>,
    // Rust
    pub(super) rust_ws: &'a RustWorkspaceGraph,
    pub(super) rust_crates: &'a HashMap<String, String>,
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
    pub(super) java_ignored: &'a HashSet<&'static str>,
    pub(super) java_overload_params: &'a HashMap<i64, crate::java_overload::JavaParams>,
    pub(super) kotlin_package: &'a HashMap<i64, usize>,
    pub(super) kotlin_star_pkgs: &'a HashMap<i64, Vec<usize>>,
    pub(super) kotlin_named_imports: &'a HashMap<(i64, usize), Vec<Box<str>>>,
    pub(super) kotlin_lambda_recv: &'a HashMap<&'a str, Vec<&'a str>>,
    pub(super) kotlin_lambda_recv_by_file: &'a HashMap<(i64, &'a str), Vec<&'a str>>,
    // C#, PHP
    pub(super) declared: &'a DeclaredPackages,
    pub(super) csharp_ext_methods: &'a HashMap<(&'a str, &'a str), Vec<(i64, &'a str)>>,
    pub(super) csharp_ext_by_name: &'a HashMap<&'a str, Vec<(i64, &'a str, &'a str)>>,
    pub(super) php_classes: &'a HashMap<String, Option<i64>>,
    // Ruby
    pub(super) ruby_alias_names: &'a HashSet<&'a str>,
    pub(super) ruby_attrs: &'a HashMap<(i64, &'a str), &'a ResolverSymbol>,
    pub(super) ruby_classes_by_file: &'a HashMap<i64, Vec<&'a ResolverSymbol>>,
    // Swift
    pub(super) swift_targets: &'a HashMap<i64, (&'a str, bool, &'a str)>,
    pub(super) swift_sigs: &'a crate::swift_args::SwiftSigs,
    pub(super) swift_props: &'a HashMap<(i64, &'a str), Vec<&'a ResolverSymbol>>,
    pub(super) swift_enum_cases: &'a HashMap<&'a str, Vec<&'a ResolverSymbol>>,
    pub(super) swift_inits_by_label: &'a HashMap<&'a str, Vec<&'a ResolverSymbol>>,
    // Flags
    /// Some file's code can't call some other's (a Rust core with TypeScript bindings).
    pub(super) mixed_languages: bool,
    pub(super) has_any_test_nested: bool,
    // What a file outside a partial sync imports, worked out when it is asked for
    pub(super) defining_scope: &'a (dyn Fn(&i64) -> Option<&'a FileLayer1Out> + Sync),
    pub(super) defining_imports: &'a (dyn Fn(&i64) -> Option<&'a HashSet<i64>> + Sync),
}

impl<'a> Repo<'a> {
    fn test_nested_by_file_name(&self, fid: i64, name: &str) -> Vec<&'a ResolverSymbol> {
        if !self.has_any_test_nested {
            return Vec::new();
        }
        self.syms_by_file_name
            .get(&(fid, name))
            .map(|list| {
                list.iter()
                    .copied()
                    .filter(|s| s.is_test_nested())
                    .collect()
            })
            .unwrap_or_default()
    }

    // ES-module visibility gate for the name-guessing tiers (1c `imported_file`, Priority-5 global):
    // a TS/TSX/JS caller cannot reach a non-exported, non-escaping top-level function / constant /
    // class of ANOTHER file that is an ES module. Script files, `.d.ts`, CommonJS, ambient
    // (`declare`) symbols and other languages are never gated.
    fn invisible_to_ts_caller(&self, src: &FileRecord, s: &ResolverSymbol) -> bool {
        matches!(
            src.language,
            Language::TypeScript | Language::Tsx | Language::JavaScript
        ) && s.file_id != src.id
            && !s.exported
            && !s.is_export_default()
            && !s.is_nested_local()
            && !s.is_ambient()
            && matches!(
                s.kind,
                SymbolKind::Function | SymbolKind::Constant | SymbolKind::Class
            )
            && !s.qualified_name().contains("::")
            && !s.is_test_nested()
            && self.file_by_id.get(&s.file_id).is_some_and(|f| f.is_module)
    }

    // The bare-name global tiers (Priority-5, `global_type_ref`) also never reach a function nested
    // inside a test callback of another file: it is a local of that callback. (Tier 1c keeps them:
    // there they stand in for escaping closures returned from an imported fixture factory.)
    fn hidden_from_global(&self, src: &FileRecord, s: &ResolverSymbol) -> bool {
        self.invisible_to_ts_caller(src, s)
            || (s.file_private && s.file_id != src.id)
            || (matches!(
                src.language,
                Language::TypeScript | Language::Tsx | Language::JavaScript
            ) && s.file_id != src.id
                && s.is_test_nested())
    }

    // Whether a class or one of its bases has a member `name` that the resolver did not pick: one of
    // several overloads, a function in a field, or an abstract member, which Rust and Go do not index.
    fn may_have_member(&self, class: i64, name: &str, lang: Language) -> bool {
        let mut seen = vec![class];
        let mut at = 0;
        while let Some(&id) = seen.get(at) {
            at += 1;
            let Some(sym) = self.sym_by_id.get(&id) else { continue };
            let is_abstract = matches!(sym.kind, SymbolKind::Interface | SymbolKind::Trait);
            if self.methods_by_class_id.contains_key(&(id, name))
                || (is_abstract && (lang == Language::Go || (lang == Language::Rust && id == class)))
                || (lang != Language::Java
                    && (self.field_type_by_owner.contains_key(&(sym.name(), name))
                        || self.sym_by_file_qname
                            .get(&(sym.file_id, format!("{}::{name}", sym.qualified_name()).as_str()))
                            .is_some()))
            {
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

/// Links the calls of one file, and says for each call what the resolver found out about it.
pub(super) fn resolve_file<'a>(
    repo: &Repo<'a>,
    file_id: &i64,
    call_blob: &[u8],
    bind_blob: &[u8],
    barrel_cache: &mut BarrelCache,
) -> Option<ResolvedFile> {
    let &Repo {
        file_by_id,
        sym_by_id,
        sym_by_file_qname,
        syms_by_name,
        syms_by_file_name,
        escaping_by_file_name,
        nested_by_file,
        syms_by_type_method,
        methods_by_class_id,
        path_to_id,
        path_rank,
        stem_to_ids,
        all_path_segments,
        known_class_names,
        nested_name_counts,
        common_ignored,
        supertypes_by_class,
        subclasses_by_base,
        class_bases,
        resolved_bases_by_sym_id,
        resolved_subs_by_sym_id,
        library_below,
        field_type_by_owner,
        field_owner_conflicts,
        field_types_by_name,
        fn_return_type_by_owner,
        fn_return_owner_conflicts,
        fn_return_types_by_name,
        free_fn_return_types_by_name,
        returns_receiver,
        imported_files,
        star_imported_files,
        import_bindings,
        module_bindings,
        member_bindings,
        unsure_bindings,
        barrel_star,
        barrel_named,
        tsconfig,
        ts_external_bindings,
        go_pkg_import_bindings,
        go_external_pkg_bindings,
        go_pkg_files_by_dir,
        rust_ws,
        rust_crates,
        rust_external_bindings,
        py_roots,
        py_external_bindings,
        py_property_ids,
        py_property_names,
        py_setter_ids,
        py_setter_names,
        py_plain_attr_names,
        java_ignored,
        java_overload_params,
        kotlin_package,
        kotlin_star_pkgs,
        kotlin_named_imports,
        kotlin_lambda_recv,
        kotlin_lambda_recv_by_file,
        declared,
        csharp_ext_methods,
        csharp_ext_by_name,
        php_classes,
        ruby_alias_names,
        ruby_attrs,
        ruby_classes_by_file,
        swift_targets,
        swift_sigs,
        swift_props,
        swift_enum_cases,
        swift_inits_by_label,
        library_types,
        mixed_languages,
        defining_scope,
        defining_imports,
        ..
    } = repo;
    let is_class_like = |s: &ResolverSymbol| is_class_like(file_by_id, s);
    let src_file = *file_by_id.get(file_id)?;
    let Ok(calls) = crate::callblob::calls_borrowed(call_blob) else {
        return None;
    };
    let mut decoded_fn_scopes: HashMap<&str, HashMap<&str, &str>> = HashMap::new();
    if !bind_blob.is_empty() {
        let _ = crate::store::bindblob::decode_borrowed_into(
            bind_blob,
            &mut decoded_fn_scopes,
        );
    }
    let file_fn_scopes = (!decoded_fn_scopes.is_empty()).then_some(&decoded_fn_scopes);
    // Grown as edges resolve: most calls resolve to nothing, so one slot per call would
    // hold ~100 bytes per call for every file in flight.
    let mut edges: Vec<ResolvedEdge> = Vec::new();
    let mut results = CallResults::new();
    let mut edges_before = 0;
    let file_imports = imported_files.get(file_id);
    // The same in path order, for the lookups that go through them: a set of file ids has
    // another order in every fresh index, and so would the matches.
    let ordered_imports: std::cell::OnceCell<Vec<i64>> = std::cell::OnceCell::new();
    let imports_by_path = || -> Option<&Vec<i64>> {
        let set = file_imports?;
        Some(ordered_imports.get_or_init(|| {
            let mut ids: Vec<i64> = set.iter().copied().collect();
            ids.sort_unstable_by_key(|id| path_rank.get(id).copied());
            ids
        }))
    };
    // Java, Kotlin: the return type of method `m` that `class` inherits, with `None` for the
    // type it is called on. Nothing when the nearest class that has `m` leaves the type open.
    let inherited_return = |class: &ResolverSymbol, m: &str| -> Option<Option<&str>> {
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
    };
    // The class of that name, when there is one (of two copies of a source tree, the caller's).
    let only_class_named = |name: &str| -> Option<&ResolverSymbol> {
        let path = |c: &ResolverSymbol| file_by_id.get(&c.file_id).map_or("", |f| f.path.as_str());
        let mut classes: Vec<&ResolverSymbol> =
            syms_by_name.get(name)?.iter().copied().filter(|c| is_class_like(c)).collect();
        let paths: Vec<&str> = classes.iter().map(|c| path(c)).collect();
        prefer_caller_tree(&mut classes, &src_file.path, &paths);
        match classes.as_slice() {
            [class] => Some(*class),
            _ => None,
        }
    };
    let recv_types = RecvTypes {
        field_type_by_owner: &field_type_by_owner,
        field_owner_conflicts: &field_owner_conflicts,
        field_types_by_name: &field_types_by_name,
        fn_return_type_by_owner: &fn_return_type_by_owner,
        fn_return_owner_conflicts: &fn_return_owner_conflicts,
        fn_return_types_by_name: &fn_return_types_by_name,
        class_bases: &class_bases,
        file_id: *file_id,
        file_imports,
        names_are_guesses: src_file.language == Language::Php,
        language: src_file.language,
        mixed_files: mixed_languages.then_some(file_by_id),
        anc_cache: std::cell::RefCell::new(HashMap::new()),
    };
    // A Kotlin top-level function of file `id` named `name` is in scope here: same file or
    // package, or its package imported with `.*` or the name imported.
    let kotlin_fn_visible = |id: i64, name: &str| {
        id == *file_id
            || kotlin_package.get(&id).is_some_and(|p| {
                kotlin_package.get(file_id) == Some(p)
                    || kotlin_star_pkgs.get(file_id).is_some_and(|v| v.contains(p))
                    || kotlin_named_imports
                        .get(&(*file_id, *p))
                        .is_some_and(|v| v.iter().any(|n| &**n == name))
            })
    };
    let extension_visible = |id: i64| {
        id == *file_id || file_imports.is_some_and(|set| set.contains(&id))
            || match src_file.language {
                Language::Swift => swift_targets.get(file_id) == swift_targets.get(&id),
                Language::Kotlin => kotlin_package.get(file_id) == kotlin_package.get(&id),
                _ => true,
            }
    };
    let file_imp_binds = import_bindings.get(file_id);
    let mod_local_binds = module_bindings.get(file_id);
    // PHP: the file declaring class `name` in this file's namespace, unless a `use`
    // brings in a different class under that name.
    let php_same_namespace_file = |name: &str| -> Option<i64> {
        if file_imp_binds.is_some_and(|b| b.contains_key(name)) {
            return None;
        }
        let ns = declared.get(file_id)?;
        php_classes
            .get(format!("{ns}/{name}").as_str())
            .copied()
            .flatten()
            .filter(|fid| fid != file_id)
    };
    let ignored_calls = if src_file.language == Language::Java {
        &java_ignored
    } else {
        &common_ignored
    };

    // Kotlin: the declaring files of what each callee name last resolved to in this file,
    // for the receiver types of its trailing lambdas (`apiKey("k") { validate { } }`).
    let mut kt_last_resolved: HashMap<&str, Vec<i64>> = HashMap::new();
    for (caller_qname_s, receiver_s, callee_name_s, line_val, arg_count, call_labels) in calls {
        settle_call(&mut results, &edges[edges_before..]);
        edges_before = edges.len();
        results.next();
        let caller_qname = &StrRef(caller_qname_s);
        // Set again below when this call resolves; a call that does not resolve (or leaves
        // by an early path) must not keep an earlier same-named call's targets.
        if src_file.language == Language::Kotlin {
            kt_last_resolved.remove(callee_name_s);
        }
        // PHP marks `$this->x()` receivers as `x()`: a call result, typed only by `x`'s
        // return type. Strip the marker so every other rule sees the plain name.
        // Other languages keep their receivers as parsed (`base()` in Rust).
        let is_php = src_file.language == Language::Php;
        // PHP marks `redirect()->m()` receivers as `@fncall:redirect`: a plain function's result.
        let recv_fn_call = receiver_s.filter(|_| is_php).and_then(|r| r.strip_prefix("@fncall:"));
        let receiver_s = recv_fn_call.or(receiver_s);
        // Ruby `@rbself`: a receiver name that is no local (`scope.x`), a call on `self`
        // resolved on the caller's class and its ancestors only.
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
        let rb_self_only =
            src_file.language == Language::Ruby && receiver_s == Some("@rbself");
        let receiver_s = if rb_self_only { None } else { receiver_s };
        // Ruby `@new:Gem` (`Gem::Version.new`), C# and Java `@new:Outer` (`new Outer.Inner()`):
        // a constructor call whose class sits under that namespace or class.
        let (receiver_s, rb_new_ns) = match receiver_s {
            Some(r)
                if matches!(src_file.language, Language::Ruby | Language::CSharp | Language::Java)
                    && r.starts_with("@new:") =>
            {
                (Some("@new"), Some(&r["@new:".len()..]))
            }
            other => (other, None),
        };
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
            || (is_php || matches!(src_file.language, Language::Java | Language::CSharp | Language::Kotlin | Language::Rust))
                && receiver_s.is_some_and(|r| r.len() > 2 && r.ends_with("()"));
        // PHP marks `(new X(...))->m()` receivers as `new X`: an instance of `X`, not `X::m()`.
        let recv_new_obj = receiver_s.filter(|_| is_php).and_then(|r| r.strip_prefix("new "));
        let receiver = receiver_s
            .map(|r| match recv_new_obj {
                Some(ty) => ty,
                None if recv_is_call && recv_fn_call.is_none() => &r[..r.len() - 2],
                None => r,
            })
            .map(StrRef);
        let callee_name = &StrRef(callee_name_s);
        let line = &line_val;
        // No file can use another file's private member, however the receiver was typed.
        let closed_here = |dst: &ResolverSymbol| dst.file_private && dst.file_id != *file_id;
        let src_sym = {
            let direct = sym_by_file_qname.get(&(*file_id, caller_qname.as_str())).copied();
            match direct {
                Some(s) if s.start_line <= *line && *line <= s.end_line => Some(s),
                other => {
                    let short = caller_qname
                        .rsplit_cc()
                        .next()
                        .unwrap_or(caller_qname.as_str());
                    syms_by_file_name
                        .get(&(*file_id, short))
                        .and_then(|list| {
                            list.iter().copied().find(|s| {
                                s.qualified_name() == caller_qname.as_str()
                                    && s.start_line <= *line
                                    && *line <= s.end_line
                            })
                        })
                        .or_else(|| {
                            swift_props
                                .get(&(*file_id, caller_qname.as_str()))?
                                .iter()
                                .copied()
                                .find(|s| s.start_line <= *line && *line <= s.end_line)
                        })
                        .or(other)
                }
            }
        };
        let src_sym_id = src_sym.map(|s| s.id);
        let src_is_test = src_file.is_test || src_sym.map(|s| s.is_test).unwrap_or(false);
        // For `this`/`super`/class-owner inference, strip trailing `@nested` segments so
        // `Svc::run::helper` resolves class owner `Svc` just like `Svc::run`.
        let owner_caller: &str = {
            let mut cur = caller_qname.as_str();
            while let Some(sym) = sym_by_file_qname.get(&(*file_id, cur)).copied() {
                if !sym.is_nested_local() {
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
        let fn_local_binds = file_fn_scopes.and_then(|m| m.get(caller_qname.as_str()));
        let lookup_local_bind = |var: &str| -> Option<&str> {
            if let Some(&v) = fn_local_binds.and_then(|m| m.get(var)) {
                return Some(v);
            }
            if let Some(scopes) = file_fn_scopes {
                let mut cur: &str = caller_qname.as_str();
                while let Some((parent, _)) = cur.rsplit_once_cc() {
                    if let Some(&v) = scopes.get(parent).and_then(|m| m.get(var)) {
                        return Some(v);
                    }
                    cur = parent;
                }
            }
            mod_local_binds.and_then(|m| m.get(var))
        };
        // Receiver / value-type lookups: like `lookup_local_bind`, but destructuring-pattern
        // locals (`@destr:`, `@param:`, `@local:pattern`) are transparent (the walk continues
        // to enclosing scopes), so
        // `x.foo()` resolves exactly as it did before destructured names were recorded.
        let lookup_recv_bind = |var: &str| -> Option<&str> {
            let keep = |v: &str| {
                !v.starts_with("@destr:")
                    && !v.starts_with("@param:")
                    && v != crate::parser::TS_PATTERN_LOCAL_TAG
            };
            if let Some(&v) = fn_local_binds
                .and_then(|m| m.get(var))
                .filter(|&&v| keep(v))
            {
                return Some(v);
            }
            if let Some(scopes) = file_fn_scopes {
                let mut cur: &str = caller_qname.as_str();
                while let Some((parent, _)) = cur.rsplit_once_cc() {
                    if let Some(&v) = scopes
                        .get(parent)
                        .and_then(|m| m.get(var))
                        .filter(|&&v| keep(v))
                    {
                        return Some(v);
                    }
                    cur = parent;
                }
            }
            mod_local_binds
                .and_then(|m| m.get(var))
                .filter(|&v| keep(v))
        };
        // `true` when `var` is bound in the caller's function scope (or an enclosing one),
        // i.e. NOT only at module level.
        let is_fn_scope_bound = |var: &str| -> bool {
            if fn_local_binds.map(|m| m.contains_key(var)).unwrap_or(false) {
                return true;
            }
            if let Some(scopes) = file_fn_scopes {
                let mut cur: &str = caller_qname.as_str();
                while let Some((parent, _)) = cur.rsplit_once_cc() {
                    if scopes.get(parent).map(|m| m.contains_key(var)).unwrap_or(false) {
                        return true;
                    }
                    cur = parent;
                }
            }
            false
        };

// Walk exact resolved base `sym_id`s (BFS up to depth 6, returning matches at first matching depth)
let resolve_method_in_base_ids = |start_cls_id: i64, meth_name: &str| -> Vec<&ResolverSymbol> {
    let mut visited: HashSet<i64> = HashSet::new();
    let mut queue: std::collections::VecDeque<(i64, usize)> =
        std::collections::VecDeque::new();
    visited.insert(start_cls_id);
    queue.push_back((start_cls_id, 0));
    let mut found: Vec<&ResolverSymbol> = Vec::new();
    let mut found_depth: Option<usize> = None;
    while let Some((cur_id, depth)) = queue.pop_front() {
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
                if !visited.insert(base_id) {
                    continue;
                }
                if let Some(mlist) =
                    methods_by_class_id.get(&(base_id, meth_name))
                {
                    for m in mlist {
                        if !found.iter().any(|x| x.id == m.id) {
                            found.push(*m);
                            found_depth = Some(depth + 1);
                        }
                    }
                }
                if found_depth.is_none() {
                    queue.push_back((base_id, depth + 1));
                }
            }
        }
    }
    found
};

// Dedicated path for `@new` constructor calls (`new Type(...)`, C++/Java/C#/PHP/JS):
// resolve to constructor (`Type::Type` / `Type::__construct` / `Type::initialize` / `Type::constructor`)
// filtered by arity where available, AND link to the Class/Struct (or JS constructor Function).
if receiver.as_deref() == Some("@new") {
    // Kotlin: `Deflater(nowrap = true)` inside a class that declares `fun Deflater(..)`
    // calls that member, which shadows the class's constructor.
    if src_file.language == Language::Kotlin && !owner_caller.is_empty() {
        let member: Vec<&ResolverSymbol> = syms_by_file_name
            .get(&(*file_id, callee_name.as_str()))
            .into_iter()
            .flatten()
            .copied()
            .filter(|s| {
                s.kind == SymbolKind::Method
                    && Some(s.id) != src_sym_id
                    // A secondary constructor (`Segment::Segment`) is not such a member.
                    && s.qualified_name().rsplit_once_cc().is_some_and(|(o, _)| {
                        o.rsplit_cc().next() != Some(callee_name.as_str())
                            && (owner_caller == o
                                || owner_caller.strip_prefix(o).is_some_and(|r| r.starts_with("::")))
                    })
                    && arg_count.map_or(true, |k| s.matches_arity(k))
            })
            .collect();
        if member.len() == 1 {
            edges.push(ResolvedEdge {
                src_file_id: *file_id,
                dst_file_id: member[0].file_id,
                src_symbol_id: src_sym_id,
                dst_symbol_id: Some(member[0].id),
                kind: EdgeKind::Calls,
                weight: 0.9,
                line: Some(*line),
                detail: Cow::Borrowed("self_method"),
            });
            continue;
        }
    }
    let mut rb_new_ns = rb_new_ns;
    if let Some(outer) = rb_new_ns.filter(|_| src_file.language == Language::Java) {
        let nested = format!("{outer}::{callee_name}");
        let declared = syms_by_name.get(callee_name.as_str()).into_iter().flatten().any(|s| {
            s.qualified_name().strip_suffix(nested.as_str()).is_some_and(|q| q.is_empty() || q.ends_with("::"))
        });
        if !declared && !known_class_names.contains(outer) {
            results.set(CallResult::Outside);
            continue;
        }
        // `Outer` gets the class from its own base.
        if !declared {
            rb_new_ns = None;
        }
    }
    // A Swift nested type (`Outer.Version`) is named bare only inside `Outer` or an
    // extension of it; elsewhere a bare `Version(...)` is another type.
    let swift_nested_visible = |s: &ResolverSymbol| {
        src_file.language != Language::Swift
            || s.qualified_name().rsplit_once_cc().is_none_or(|(outer, _)| {
                owner_caller == outer
                    || owner_caller
                        .strip_prefix(outer)
                        .is_some_and(|rest| rest.starts_with("::"))
            })
    };
    let in_rb_ns = |s: &&ResolverSymbol| {
        rb_new_ns.is_none_or(|ns| {
            let qn = s.qualified_name();
            // C# names carry no namespace: the outer segment of an alias target may be
            // one, so a top-level type fits too.
            if src_file.language == Language::CSharp && qn == callee_name.as_str() {
                return true;
            }
            qn.strip_suffix(callee_name.as_str())
                .and_then(|head| head.strip_suffix("::"))
                .is_some_and(|head| {
                    head == ns || head.ends_with(&format!("::{ns}"))
                })
        })
    };
    let is_ctor_target = |s: &&ResolverSymbol| {
        in_rb_ns(s)
            && (matches!(s.kind, SymbolKind::Class | SymbolKind::Struct)
            || (src_file.language == Language::Swift && s.kind == SymbolKind::Enum)
            || (matches!(
                src_file.language,
                Language::JavaScript
                    | Language::TypeScript
                    | Language::Tsx
                    | Language::Kotlin
                    | Language::Swift
            ) && s.kind == SymbolKind::Function))
            && swift_nested_visible(s)
            && !closed_here(s)
    };
    let ctor_method_name: Option<&str> = match src_file.language {
        Language::Php => Some("__construct"),
        Language::Ruby => Some("initialize"),
        Language::Swift => Some("init"),
        Language::Cpp | Language::C | Language::Java | Language::CSharp | Language::Kotlin => {
            Some(callee_name.as_str())
        }
        _ => None,
    };
    let mut class_hits: Vec<(&ResolverSymbol, f64, &'static str)> = Vec::new();
    let mut ctor_hits: Vec<(&ResolverSymbol, f64, &'static str)> = Vec::new();

    // 1. Same-file class/constructor
    if let Some(list) = syms_by_file_name.get(&(*file_id, callee_name.as_str())) {
        for s in list {
            if is_ctor_target(s) {
                class_hits.push((*s, 0.94, "new_same_file"));
            }
        }
    }
    // Tests and closures reuse a class name in sibling scopes (`test('a', () => {
    // class Mock {}; new Mock() })`). The one declared earlier inside the calling
    // scope wins.
    if matches!(
        src_file.language,
        Language::JavaScript | Language::TypeScript | Language::Tsx
    ) && class_hits.len() > 1
    {
        if let Some(caller) = src_sym {
            // Whole lines only: minified bundles put every scope on one line.
            let inside = |s: &ResolverSymbol| {
                caller.start_line < s.start_line && s.end_line < *line
            };
            if class_hits.iter().filter(|(s, _, _)| inside(s)).count() == 1 {
                class_hits.retain(|(s, _, _)| inside(s));
            }
        }
    }
    // Bundlers reuse short constructor names in independent closures. A file
    // match alone cannot distinguish them. Prefer an explicit local binding.
    if src_file.language == Language::JavaScript && class_hits.len() > 1 {
        if let Some(target) = lookup_local_bind(callee_name)
            .and_then(|binding| binding.strip_prefix("@fn:"))
        {
            class_hits.retain(|(s, _, _)| s.qualified_name() == target);
        }
        if class_hits.len() != 1 {
            results.set(CallResult::NotVisible);
            continue;
        }
    }
    // 1b. Explicit imported binding (`const Em = require('./emitter'); new Em()` or aliased import)
    if class_hits.is_empty() {
        if let Some((dst_fid, orig_opt)) =
            file_imp_binds.and_then(|m| m.get(callee_name.as_str()))
        {
            let lookup = orig_opt.as_deref().unwrap_or(callee_name.as_str());
            if let Some((_rfid, rsid)) = resolve_through_barrels(
                dst_fid,
                lookup,
                &syms_by_file_name,
                &barrel_star,
                &barrel_named,
                barrel_cache,
            ) {
                if let Some(s) = sym_by_id.get(&rsid) {
                    if is_ctor_target(s) {
                        class_hits.push((*s, 0.92, "new_imported"));
                    }
                }
            }
            if class_hits.is_empty() {
                if let Some(list) = syms_by_file_name.get(&(dst_fid, lookup)) {
                    for s in list {
                        if is_ctor_target(s) {
                            class_hits.push((*s, 0.92, "new_imported"));
                        }
                    }
                }
            }
        }
    }
    // `import java.io.IOException;`: the call constructs that class, not a repo one.
    let library_class = library_types.library_names.contains(&(*file_id, callee_name.as_str()));
    // 1c. PHP: a class of the file's own namespace needs no `use`.
    if class_hits.is_empty() && src_file.language == Language::Php && !library_class {
        if let Some(fid) = php_same_namespace_file(callee_name.as_str()) {
            if let Some(list) = syms_by_file_name.get(&(fid, callee_name.as_str())) {
                for s in list {
                    if is_ctor_target(s) {
                        class_hits.push((*s, 0.92, "new_imported"));
                    }
                }
            }
        }
    }
    // 2. Imported files (and Java same-package siblings). Not PHP: a `use` names one
    // class (bound in 1b), and another imported file's same-named class is either
    // imported under an alias or not imported at all.
    if class_hits.is_empty() && src_file.language != Language::Php && !library_class {
        if let Some(imps) = imports_by_path() {
            for dst_fid in imps {
                if let Some(list) = syms_by_file_name.get(&(*dst_fid, callee_name.as_str()))
                {
                    for s in list {
                        // TS constructs classes only: an unbound `new Response(..)` is
                        // the Web API class, not an imported module's function.
                        if is_ctor_target(s)
                            && (s.kind == SymbolKind::Class
                                || !matches!(
                                    src_file.language,
                                    Language::TypeScript | Language::Tsx
                                ))
                        {
                            class_hits.push((*s, 0.90, "new_imported"));
                        }
                    }
                }
            }
        }
    }
    // Kotlin multiplatform: a class in a source set of another platform family is not
    // visible (a `nix` file never sees a `jvm` class of its package).
    if src_file.language == Language::Kotlin && !class_hits.is_empty() {
        class_hits.retain(|(s, _, _)| {
            file_by_id
                .get(&s.file_id)
                .is_none_or(|f| kotlin_platforms_compatible(&src_file.path, &f.path))
        });
    }
    if class_hits.is_empty() && src_file.language == Language::Java && !library_class {
        let sd = parent_dir(&src_file.path);
        if let Some(all_hits) = syms_by_name.get(callee_name.as_str()) {
            for s in all_hits {
                if is_ctor_target(s)
                    && file_by_id.get(&s.file_id).is_some_and(|f| {
                        f.language == Language::Java && parent_dir(&f.path) == sd
                    })
                {
                    class_hits.push((*s, 0.90, "new_same_package"));
                }
            }
            // The same package in another source folder (`src/test/java` and `src/main/java`).
            if class_hits.is_empty() {
                let package = java_package_dir(&src_file.path);
                let path_of = |s: &ResolverSymbol| file_by_id.get(&s.file_id).map_or("", |f| f.path.as_str());
                let mut found: Vec<&ResolverSymbol> = all_hits
                    .iter()
                    .copied()
                    .filter(|s| {
                        is_ctor_target(s)
                            && (rb_new_ns.is_some() || s.qualified_name() == s.name())
                            && path_of(s).ends_with(".java")
                            && java_package_dir(path_of(s)) == package
                    })
                    .collect();
                let paths: Vec<&str> = found.iter().map(|s| path_of(s)).collect();
                prefer_caller_tree(&mut found, &src_file.path, &paths);
                if let [only] = found.as_slice() {
                    class_hits.push((*only, 0.90, "new_same_package"));
                }
            }
        }
    }
    // 3. Unique repo-wide compatible type
    if class_hits.is_empty() && !library_class {
        if let Some(all_hits) = syms_by_name.get(callee_name.as_str()) {
            let compat: Vec<&ResolverSymbol> = all_hits
                .iter()
                .copied()
                .filter(|s| {
                    is_ctor_target(s)
                        && !repo.hidden_from_global(src_file, s)
                        // TS constructs classes only: an unbound `new Response(..)` is
                        // the Web API class, not a repo's `const Response = (..) => ..`.
                        && (s.kind == SymbolKind::Class
                            || !matches!(
                                src_file.language,
                                Language::TypeScript | Language::Tsx
                            ))
                        // A class declared in another test file (in its `describe(..)`
                        // callback, or exported to tests that import it) is not a
                        // global of this module.
                        && !(s.file_id != src_file.id
                            && matches!(
                                src_file.language,
                                Language::TypeScript | Language::Tsx | Language::JavaScript
                            )
                            && (file_by_id.get(&s.file_id).is_some_and(|f| f.is_test)
                                || s.qualified_name().split("::").any(|seg| {
                                    seg.starts_with("describe:")
                                        || seg.starts_with("it(")
                                        || seg.starts_with("test(")
                                })))
                        && file_by_id.get(&s.file_id).is_some_and(|df| {
                            languages_compatible(src_file.language, df.language)
                                && (src_file.language != Language::Kotlin
                                    || kotlin_platforms_compatible(&src_file.path, &df.path))
                        })
                })
                .collect();
            let prod: Vec<&ResolverSymbol> = compat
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
            let eff = if !prod.is_empty() { prod } else { compat };
            if eff.len() == 1 {
                class_hits.push((eff[0], 0.82, "new_global"));
            }
        }
    }

    // Inside `Config`, a bare `Version` is `Config.Version`: the innermost enclosing
    // type's nested type shadows outer and top-level ones.
    if src_file.language == Language::Swift && class_hits.len() > 1 {
        let depth = |d: &ResolverSymbol| {
            d.qualified_name()
                .rsplit_once_cc()
                .filter(|(outer, _)| {
                    owner_caller == *outer
                        || owner_caller
                            .strip_prefix(outer)
                            .is_some_and(|rest| rest.starts_with("::"))
                })
                .map_or(0, |(outer, _)| outer.len())
        };
        let best = class_hits.iter().map(|(d, _, _)| depth(d)).max().unwrap_or(0);
        if best > 0 {
            class_hits.retain(|(d, _, _)| depth(d) == best);
        }
    }
    // A capitalized Swift function (`XCTAssertEqual(a, b)`) is a call like any other: its
    // overloads must fit the arguments.
    if let (Language::Swift, Some(call)) = (src_file.language, call_labels) {
        if class_hits.iter().any(|(s, _, _)| swift_sigs.contains_key(&s.id)) {
            swift_pick_overloads(&mut class_hits, call, &swift_sigs, &swift_targets);
        }
    }
    // Look up explicit constructor method on each resolved class (or up its superclass chain)
    if let Some(cm) = ctor_method_name {
        for &(cls, w, reason) in &class_hits {
            if src_file.language == Language::Swift {
                // Keep the type edge and choose the init whose parameter labels fit
                // the call. Without labels, only when the type and its extensions
                // agree on one init.
                if let Some(inits) = syms_by_type_method.get(&(cls.name(), cm)) {
                    let visible: Vec<&ResolverSymbol> = inits.iter().copied().filter(|s| {
                        s.kind == SymbolKind::Method
                            && swift_targets.contains_key(&s.file_id)
                            && (swift_targets.get(&s.file_id) == swift_targets.get(&cls.file_id)
                                || extension_visible(s.file_id))
                            && s.qualified_name().rsplit_once_cc()
                                .is_some_and(|(owner, _)| owner == cls.qualified_name())
                    }).collect();
                    match call_labels {
                        Some(call) => {
                            let mut fit: Vec<(&ResolverSymbol, f64, &'static str)> =
                                visible.into_iter().map(|s| (s, w, reason)).collect();
                            swift_pick_overloads(&mut fit, call, &swift_sigs, &swift_targets);
                            ctor_hits.extend(fit);
                        }
                        None => {
                            if let [init] = visible.as_slice() {
                                ctor_hits.push((*init, w, reason));
                            }
                        }
                    }
                }
                continue;
            }
            if !matches!(cls.kind, SymbolKind::Class | SymbolKind::Struct) {
                continue;
            }
            let mut found_for_cls = false;
            if let Some(list) = syms_by_file_name.get(&(cls.file_id, cm)) {
                for s in list {
                    if s.kind == SymbolKind::Method
                        && s.qualified_name()
                            .rsplit_once_cc()
                            .is_some_and(|(o, _)| {
                                o == cls.qualified_name()
                                    || o.rsplit_cc().next() == Some(cls.name())
                            })
                        && arg_count.map_or(true, |k| s.matches_arity(k))
                    {
                        ctor_hits.push((*s, w, reason));
                        found_for_cls = true;
                    }
                }
            }
            if !found_for_cls {
                for anc_ctor in resolve_method_in_base_ids(cls.id, cm) {
                    if arg_count.map_or(true, |k| anc_ctor.matches_arity(k)) {
                        ctor_hits.push((anc_ctor, w - 0.04, "new_inherited_ctor"));
                    }
                }
            }
        }
    }

    for (dst, weight, reason) in ctor_hits {
        if Some(dst.id) == src_sym_id || closed_here(dst) {
            continue;
        }
        edges.push(ResolvedEdge {
            src_file_id: *file_id,
            dst_file_id: dst.file_id,
            src_symbol_id: src_sym_id,
            dst_symbol_id: Some(dst.id),
            kind: EdgeKind::Calls,
            weight,
            line: Some(*line),
            detail: Cow::Borrowed(reason),
        });
    }
    // A Swift type body building its own type (`static var x: Self { self.init() }`)
    // is a construction site like any other, not recursion.
    let src_is_type_body = src_file.language == Language::Swift
        && src_sym.is_some_and(|s| {
            matches!(s.kind, SymbolKind::Class | SymbolKind::Struct | SymbolKind::Enum)
        });
    for (dst, weight, reason) in class_hits {
        if Some(dst.id) == src_sym_id && !src_is_type_body {
            continue;
        }
        edges.push(ResolvedEdge {
            src_file_id: *file_id,
            dst_file_id: dst.file_id,
            src_symbol_id: src_sym_id,
            dst_symbol_id: Some(dst.id),
            kind: EdgeKind::Calls,
            weight,
            line: Some(*line),
            detail: Cow::Borrowed(reason),
        });
    }
    let declared = known_class_names.contains(callee_name.as_str());
    results.set(if declared { CallResult::NotVisible } else { CallResult::Outside });
    continue;
}

// Dedicated path for `@super_ctor` (`super(...)` in Java / `: base(...)` in C#):
// resolve to base class constructor matching arity.
if receiver.as_deref() == Some("@super_ctor") {
    if let Some((owner, _)) = owner_caller
        .rsplit_once_cc()
        .or_else(|| owner_caller.rsplit_once('.'))
    {
        if let Some(cls) = sym_by_file_qname.get(&(*file_id, owner)) {
            if let Some(bases) = resolved_bases_by_sym_id.get(&cls.id) {
                for &base_id in bases {
                    let Some(base_cls) = sym_by_id.get(&base_id) else {
                        continue;
                    };
                    let ctor_key = match src_file.language {
                        Language::Php => "__construct",
                        Language::Swift => "init",
                        _ => base_cls.name(),
                    };
                    if let Some(ctors) =
                        methods_by_class_id.get(&(base_id, ctor_key))
                    {
                        let mut picked: Vec<(&ResolverSymbol, f64, &'static str)> =
                            ctors.iter().filter(|s| !closed_here(s)).map(|s| (*s, 0.94, "super_ctor")).collect();
                        if let (Language::Swift, Some(call)) = (src_file.language, call_labels) {
                            swift_pick_overloads(&mut picked, call, &swift_sigs, &swift_targets);
                        }
                        for (dst, weight, reason) in picked {
                            if arg_count.map_or(true, |k| dst.matches_arity(k))
                                && Some(dst.id) != src_sym_id
                            {
                                edges.push(ResolvedEdge {
                                    src_file_id: *file_id,
                                    dst_file_id: dst.file_id,
                                    src_symbol_id: src_sym_id,
                                    dst_symbol_id: Some(dst.id),
                                    kind: EdgeKind::Calls,
                                    weight,
                                    line: Some(*line),
                                    detail: Cow::Borrowed(reason),
                                });
                            }
                        }
                    }
                }
            }
        }
    }
    results.set(CallResult::NoMember);
    continue;
}

// Swift `.foo(...)`: a static member or enum case of the contextual type. `@implicit:T`
// when the code names the type (`let x: T = .foo()`); otherwise, or when `T` has no
// such member here, the one static member or enum case called `foo` among the repo's
// Swift types, if there is only one.
if let Some(hint) = receiver.as_deref().and_then(|r| r.strip_prefix("@implicit")) {
    let hint = hint.strip_prefix(':');
    // `.init(path: p, line: 1)` with no named contextual type: the initializers whose
    // labels fit the call, when they all belong to one type.
    if callee_name.as_str() == "init" && hint.is_none() {
        let Some(call) = call_labels else {
            results.set(CallResult::NoType);
            continue;
        };
        let first = call.trim_start_matches('^').split(',').next().unwrap_or("");
        let first = first.split(':').next().unwrap_or("");
        if first.is_empty() || first == "_" || first == "{" {
            results.set(CallResult::NoType);
            continue;
        }
        let mut hits: Vec<(&ResolverSymbol, f64, &'static str)> = swift_inits_by_label
            .get(first)
            .into_iter()
            .flatten()
            .copied()
            .filter(|s| {
                Some(s.id) != src_sym_id
                    && !closed_here(s)
                    && (src_is_test
                        || !(s.is_test || file_by_id.get(&s.file_id).is_some_and(|f| f.is_test)))
            })
            .map(|s| (s, 0.75, "implicit_init"))
            .collect();
        swift_pick_overloads(&mut hits, call, &swift_sigs, &swift_targets);
        // The caller's own module first.
        if hits.iter().any(|(s, _, _)| swift_targets.get(&s.file_id) == swift_targets.get(file_id)) {
            hits.retain(|(s, _, _)| swift_targets.get(&s.file_id) == swift_targets.get(file_id));
        }
        fn owner(s: &ResolverSymbol) -> Option<&str> {
            s.qualified_name().rsplit_once_cc().map(|(o, _)| o)
        }
        let one_type = hits.first().and_then(|(s, _, _)| {
            let o = owner(s)?;
            let f = s.file_id;
            hits.iter()
                .all(|(h, _, _)| owner(h) == Some(o) && swift_targets.get(&h.file_id) == swift_targets.get(&f))
                .then_some((o, f))
        });
        if let Some((owner_q, owner_fid)) = one_type {
            let mut dsts: Vec<&ResolverSymbol> = hits.iter().map(|(s, _, _)| *s).collect();
            if let Some(ty) = sym_by_file_qname.get(&(owner_fid, owner_q)) {
                if is_class_like(ty) {
                    dsts.push(*ty);
                }
            }
            for dst in dsts {
                edges.push(ResolvedEdge {
                    src_file_id: *file_id,
                    dst_file_id: dst.file_id,
                    src_symbol_id: src_sym_id,
                    dst_symbol_id: Some(dst.id),
                    kind: EdgeKind::Calls,
                    weight: 0.75,
                    line: Some(*line),
                    detail: Cow::Borrowed("implicit_init"),
                });
            }
        }
        results.set(CallResult::NoType);
        continue;
    }
    let mut hits: Vec<(&ResolverSymbol, f64, &'static str)> = syms_by_name
        .get(callee_name.as_str())
        .into_iter()
        .flatten()
        .copied()
        .filter(|s| {
            s.kind == SymbolKind::Method
                && swift_sigs
                    .get(&s.id)
                    .is_some_and(|g| g.bits & crate::swift_args::S_STATIC != 0)
        })
        .chain(swift_enum_cases.get(callee_name.as_str()).into_iter().flatten().copied())
        .filter(|s| {
            swift_targets.contains_key(&s.file_id)
                && Some(s.id) != src_sym_id
                && (src_is_test
                    || !(s.is_test
                        || file_by_id.get(&s.file_id).is_some_and(|f| f.is_test)))
        })
        .map(|s| (s, 0.80, "implicit_member"))
        .collect();
    if let Some(ty) = hint {
        let owned_by = |s: &ResolverSymbol| {
            s.qualified_name()
                .rsplit_once_cc()
                .is_some_and(|(owner, _)| owner.rsplit_cc().next() == Some(ty))
        };
        if hits.iter().any(|(s, _, _)| owned_by(s)) {
            hits.retain(|(s, _, _)| owned_by(s));
            for h in hits.iter_mut() {
                h.1 = 0.92;
            }
        }
    }
    if let Some(call) = call_labels {
        swift_pick_overloads(&mut hits, call, &swift_sigs, &swift_targets);
    }
    if let [(dst, weight, reason)] = hits.as_slice() {
        edges.push(ResolvedEdge {
            src_file_id: *file_id,
            dst_file_id: dst.file_id,
            src_symbol_id: src_sym_id,
            dst_symbol_id: Some(dst.id),
            kind: EdgeKind::Calls,
            weight: *weight,
            line: Some(*line),
            detail: Cow::Borrowed(reason),
        });
    }
    results.set(CallResult::NoType);
    continue;
}

// Dedicated path for `@type` references (Rust struct literals, enum/variant patterns,
// type annotations, GPUI action handlers) -> resolve ONLY against type/const definitions
// and emit `EdgeKind::References` (never polluting function calls or unresolved_same_name!).
if receiver.as_deref() == Some("@type") {
    let is_type_sym = |s: &&ResolverSymbol| {
        matches!(
            s.kind,
            SymbolKind::Struct
                | SymbolKind::Enum
                | SymbolKind::Trait
                | SymbolKind::Interface
                | SymbolKind::Class
                | SymbolKind::TypeAlias
                | SymbolKind::Constant
        )
    };
    let mut type_hits: Vec<(&ResolverSymbol, f64, &'static str)> = Vec::new();
    // 1. Explicit imported symbol binding
    if let Some(binds) = file_imp_binds {
        if let Some((dst_fid, orig_name)) = binds.get(callee_name.as_str()) {
            let target_name = orig_name.as_deref().unwrap_or(callee_name);
            if let Some(list) = syms_by_file_name.get(&(dst_fid, target_name)) {
                for dst in list.iter().filter(|s| is_type_sym(s)) {
                    type_hits.push((*dst, 0.98, "imported_type_ref"));
                }
            }
        }
    }
    // 2. Same-file type definition
    if type_hits.is_empty() {
        if let Some(list) = syms_by_file_name.get(&(*file_id, callee_name.as_str())) {
            for dst in list.iter().filter(|s| is_type_sym(s)) {
                if Some(dst.id) != src_sym_id
                    && !(*line >= dst.start_line && *line <= dst.end_line)
                {
                    type_hits.push((*dst, 0.92, "same_file_type_ref"));
                }
            }
        }
    }
    // 2b. PHP: a type of the file's own namespace needs no `use`.
    if type_hits.is_empty() && src_file.language == Language::Php {
        if let Some(fid) = php_same_namespace_file(callee_name.as_str()) {
            if let Some(list) = syms_by_file_name.get(&(fid, callee_name.as_str())) {
                for dst in list.iter().filter(|s| is_type_sym(s)) {
                    type_hits.push((*dst, 0.92, "imported_type_ref"));
                }
            }
        }
    }
    // 3. Imported file type definition (handles `use crate::foo::*;`). Not PHP, whose
    // `use` names one type (bound in 1); see the `@new` rule.
    if type_hits.is_empty() && src_file.language != Language::Php {
        if let Some(imps) = imports_by_path() {
            let mut hits: Vec<&ResolverSymbol> = Vec::new();
            for dst_fid in imps {
                if let Some(list) = syms_by_file_name.get(&(*dst_fid, callee_name.as_str())) {
                    hits.extend(list.iter().copied().filter(|s| is_type_sym(&s)));
                }
            }
            if !hits.is_empty() && hits.len() <= 3 {
                for dst in hits {
                    type_hits.push((dst, 0.88, "imported_file_type_ref"));
                }
            }
        }
    }
    // 4. Conservative global type match (unique or <=2 exported prod definitions)
    if type_hits.is_empty() {
        if let Some(all_hits) = syms_by_name.get(callee_name.as_str()) {
            let prod_types: Vec<&ResolverSymbol> = all_hits
                .iter()
                .copied()
                .filter(|s| {
                    is_type_sym(&s)
                        && !s.is_test
                        && file_by_id
                            .get(&s.file_id)
                            .map(|f| {
                                !f.is_test
                                    && languages_compatible(src_file.language, f.language)
                                    && (src_file.language != Language::Rust
                                        || rust_ws.can_reach(&src_file.path, &f.path, src_is_test))
                            })
                            .unwrap_or(false)
                })
                .collect();
            let exported_types: Vec<&ResolverSymbol> = prod_types
                .iter()
                .copied()
                .filter(|s| s.exported)
                .collect();
            let chosen = if prod_types.len() == 1 {
                prod_types
            } else if !exported_types.is_empty() && exported_types.len() <= 2 {
                exported_types
            } else {
                Vec::new()
            };
            for dst in chosen {
                // ES-module visibility gate (removal only, after the ambiguity choice):
                // a non-exported class of another ES module cannot be named here.
                if Some(dst.id) != src_sym_id
                    && !(dst.file_id == *file_id
                        && *line >= dst.start_line
                        && *line <= dst.end_line)
                    && !repo.hidden_from_global(src_file, dst)
                {
                    type_hits.push((dst, 0.72, "global_type_ref"));
                }
            }
        }
    }
    for (dst, weight, reason) in type_hits {
        if Some(dst.id) == src_sym_id {
            continue;
        }
        edges.push(ResolvedEdge {
            src_file_id: *file_id,
            dst_file_id: dst.file_id,
            src_symbol_id: src_sym_id,
            dst_symbol_id: Some(dst.id),
            kind: EdgeKind::References,
            weight,
            line: Some(*line),
            detail: Cow::Borrowed(reason),
        });
        if src_is_test {
            let dst_is_test = dst.is_test
                || file_by_id
                    .get(&dst.file_id)
                    .map(|f| f.is_test)
                    .unwrap_or(false);
            if !dst_is_test {
                edges.push(ResolvedEdge {
                    src_file_id: *file_id,
                    dst_file_id: dst.file_id,
                    src_symbol_id: src_sym_id,
                    dst_symbol_id: Some(dst.id),
                    kind: EdgeKind::TestOf,
                    weight: 0.90,
                    line: Some(*line),
                    detail: Cow::Borrowed("test_type_ref"),
                });
            }
        }
    }
    results.set(CallResult::Reference);
    continue;
}

// Dedicated path for Python `@property` / `@cached_property` and TypeScript `get x()` reads (`@prop:<recv>`)
// and setter writes (`@prop_set:<recv>`).
// Emits `EdgeKind::References` (never polluting normal function/method calls).
if let Some(prop_recv_raw) = receiver.as_deref().and_then(|r| r.strip_prefix("@prop:")) {
    if !py_property_names.contains(callee_name.as_str()) {
        results.set(CallResult::Reference);
        continue;
    }
    let prop_recv = prop_recv_raw
        .trim()
        .trim_start_lit("self.")
        .trim_start_lit("cls.")
        .trim_start_lit("this.");
    let prop_tail = prop_recv.rsplit('.').next().unwrap_or(prop_recv);
    let mut prop_hits: Vec<(&ResolverSymbol, f64, &'static str)> = Vec::new();
    let mut prop_known_external = false;

    let caller_owner = owner_caller
        .split("::")
        .next()
        .filter(|_| owner_caller.contains("::"))
        .or_else(|| owner_caller.rsplit_once('.').map(|(o, _)| o))
        .map(|o| o.to_string());

    if prop_recv_raw == "self" || prop_recv_raw == "cls" || prop_recv_raw == "this" {
        if let Some(owner) = caller_owner.as_deref() {
            // Use `syms_by_type_method` (multi-value) so a `@<name>.setter` / `set x()` with the same
            // qualified name never masks the getter!
            if let Some(list) =
                syms_by_type_method.get(&(owner, callee_name.as_str()))
            {
                for dst in list {
                    if dst.file_id == *file_id && py_property_ids.contains(&dst.id) {
                        prop_hits.push((*dst, 0.96, "py_property_self"));
                    }
                }
            }
            if prop_hits.is_empty() {
                for dst in resolve_in_ancestors(
                    owner,
                    callee_name,
                    *file_id,
                    file_imports,
                    &supertypes_by_class,
                    &class_bases,
                    &syms_by_type_method,
                    &file_by_id,
                ) {
                    if py_property_ids.contains(&dst.id) {
                        prop_hits.push((dst, 0.92, "py_property_inherited_self"));
                    }
                }
            }
        }
    } else {
        let resolve_fn_ret = |fname: &str| -> Option<String> {
            recv_types.ret(caller_owner.as_deref(), fname).map(|(t, _)| t.to_string())
        };
        let resolve_field_ty = |fname: &str| -> Option<String> {
            recv_types.field(caller_owner.as_deref(), fname).map(|(t, _)| t.to_string())
        };
        let raw_local_bind = lookup_recv_bind(prop_tail);
        if raw_local_bind
            .as_deref()
            .map(|s| s.starts_with("@obj") || s.starts_with("@fn:"))
            .unwrap_or(false)
        {
            results.set(CallResult::Reference);
            continue;
        }
        let resolved_local_bind = match raw_local_bind {
            Some(s) if s.starts_with("@ret:") => resolve_fn_ret(&s[5..]),
            Some(s) if s.starts_with("@field:") => resolve_field_ty(&s[7..]),
            Some(s) if s == "@local" || s.starts_with("@fn:") => None,
            other => other.map(str::to_string),
        };
        let inferred_type = resolved_local_bind
            .or_else(|| resolve_field_ty(prop_tail))
            .or_else(|| resolve_fn_ret(prop_tail));
        if let Some(type_name) = inferred_type {
            let clean_type = type_name
                .split('<')
                .next()
                .unwrap_or(&type_name)
                .trim()
                .rsplit_cc()
                .next()
                .unwrap_or(&type_name)
                .to_string();
            if let Some(list) =
                syms_by_type_method.get(&(clean_type.as_str(), callee_name.as_str()))
            {
                for dst in list {
                    let lang_ok = file_by_id
                        .get(&dst.file_id)
                        .map(|f| languages_compatible(src_file.language, f.language))
                        .unwrap_or(false);
                    if lang_ok && py_property_ids.contains(&dst.id) {
                        prop_hits.push((*dst, 0.94, "py_property_typed"));
                    }
                }
            }
            if prop_hits.is_empty() {
                for dst in resolve_in_ancestors(
                    &clean_type,
                    callee_name,
                    *file_id,
                    file_imports,
                    &supertypes_by_class,
                    &class_bases,
                    &syms_by_type_method,
                    &file_by_id,
                ) {
                    let lang_ok = file_by_id
                        .get(&dst.file_id)
                        .map(|f| languages_compatible(src_file.language, f.language))
                        .unwrap_or(false);
                    if lang_ok && py_property_ids.contains(&dst.id) {
                        prop_hits.push((dst, 0.90, "py_property_typed_inherited"));
                    }
                }
            }
            if prop_hits.is_empty()
                && clean_type
                    .chars()
                    .next()
                    .map(|c| c.is_ascii_uppercase())
                    .unwrap_or(false)
            {
                prop_known_external = true;
            }
        }
        // Fallback for untyped receivers: NEVER guess by name alone when `self.<attr> = ...`
        // exists as a plain attribute anywhere in the repo (e.g. `Response.is_closed` vs
        // `BaseClient.is_closed`)!
        let is_plain_attr = py_plain_attr_names.contains(callee_name.as_str());
        if prop_hits.is_empty() && !prop_known_external && !is_plain_attr {
            if let Some(list) = syms_by_file_name.get(&(*file_id, callee_name.as_str())) {
                let same_props: Vec<&ResolverSymbol> = list
                    .iter()
                    .copied()
                    .filter(|s| py_property_ids.contains(&s.id) && Some(s.id) != src_sym_id)
                    .collect();
                if same_props.len() == 1 {
                    prop_hits.push((same_props[0], 0.78, "py_property_same_file"));
                }
            }
        }
        if prop_hits.is_empty() && !prop_known_external && !is_plain_attr {
            if let Some(imps) = imports_by_path() {
                let mut imp_props: Vec<&ResolverSymbol> = Vec::new();
                for dst_fid in imps {
                    let lang_ok = file_by_id
                        .get(dst_fid)
                        .map(|f| languages_compatible(src_file.language, f.language))
                        .unwrap_or(false);
                    if !lang_ok {
                        continue;
                    }
                    if let Some(list) =
                        syms_by_file_name.get(&(*dst_fid, callee_name.as_str()))
                    {
                        imp_props.extend(
                            list.iter()
                                .copied()
                                .filter(|s| py_property_ids.contains(&s.id)),
                        );
                    }
                }
                if imp_props.len() == 1 {
                    prop_hits.push((imp_props[0], 0.72, "py_property_imported"));
                }
            }
        }
        if prop_hits.is_empty()
            && !prop_known_external
            && !is_plain_attr
            && ((callee_name.contains('_') && callee_name.len() >= 7)
                || callee_name.len() >= 10)
        {
            if let Some(all_hits) = syms_by_name.get(callee_name.as_str()) {
                let prod_props: Vec<&ResolverSymbol> = all_hits
                    .iter()
                    .copied()
                    .filter(|s| {
                        py_property_ids.contains(&s.id)
                            && Some(s.id) != src_sym_id
                            && !s.is_test
                            && file_by_id
                                .get(&s.file_id)
                                .map(|f| {
                                    !f.is_test
                                        && languages_compatible(src_file.language, f.language)
                                })
                                .unwrap_or(false)
                    })
                    .collect();
                if prod_props.len() == 1 {
                    prop_hits.push((prod_props[0], 0.55, "py_property_unique_global"));
                }
            }
        }
    }

    for (dst, weight, reason) in prop_hits {
        if Some(dst.id) == src_sym_id {
            continue;
        }
        edges.push(ResolvedEdge {
            src_file_id: *file_id,
            dst_file_id: dst.file_id,
            src_symbol_id: src_sym_id,
            dst_symbol_id: Some(dst.id),
            kind: EdgeKind::References,
            weight,
            line: Some(*line),
            detail: Cow::Borrowed(reason),
        });
        if src_is_test {
            let dst_is_test = dst.is_test
                || file_by_id
                    .get(&dst.file_id)
                    .map(|f| f.is_test)
                    .unwrap_or(false);
            if !dst_is_test {
                edges.push(ResolvedEdge {
                    src_file_id: *file_id,
                    dst_file_id: dst.file_id,
                    src_symbol_id: src_sym_id,
                    dst_symbol_id: Some(dst.id),
                    kind: EdgeKind::TestOf,
                    weight: 0.90,
                    line: Some(*line),
                    detail: Cow::Borrowed("test_property_read"),
                });
            }
        }
    }
    results.set(CallResult::NoType);
    continue;
}

if let Some(set_recv_raw) = receiver.as_deref().and_then(|r| r.strip_prefix("@prop_set:")) {
    if !py_setter_names.contains(callee_name.as_str()) {
        results.set(CallResult::Reference);
        continue;
    }
    let set_recv = set_recv_raw
        .trim()
        .trim_start_lit("self.")
        .trim_start_lit("cls.")
        .trim_start_lit("this.");
    let set_tail = set_recv.rsplit('.').next().unwrap_or(set_recv);
    let mut set_hits: Vec<(&ResolverSymbol, f64, &'static str)> = Vec::new();
    let caller_owner = owner_caller
        .split("::")
        .next()
        .filter(|_| owner_caller.contains("::"))
        .or_else(|| owner_caller.rsplit_once('.').map(|(o, _)| o))
        .map(|o| o.to_string());

    if set_recv_raw == "self" || set_recv_raw == "cls" || set_recv_raw == "this" {
        if let Some(owner) = caller_owner.as_deref() {
            if let Some(list) =
                syms_by_type_method.get(&(owner, callee_name.as_str()))
            {
                for dst in list {
                    if dst.file_id == *file_id && py_setter_ids.contains(&dst.id) {
                        set_hits.push((*dst, 0.96, "py_property_setter_self"));
                    }
                }
            }
            if set_hits.is_empty() {
                for dst in resolve_in_ancestors(
                    owner,
                    callee_name,
                    *file_id,
                    file_imports,
                    &supertypes_by_class,
                    &class_bases,
                    &syms_by_type_method,
                    &file_by_id,
                ) {
                    if py_setter_ids.contains(&dst.id) {
                        set_hits.push((dst, 0.92, "py_property_setter_inherited_self"));
                    }
                }
            }
        }
    } else {
        let resolve_fn_ret = |fname: &str| -> Option<String> {
            recv_types.ret(caller_owner.as_deref(), fname).map(|(t, _)| t.to_string())
        };
        let resolve_field_ty = |fname: &str| -> Option<String> {
            recv_types.field(caller_owner.as_deref(), fname).map(|(t, _)| t.to_string())
        };
        let raw_local_bind = lookup_local_bind(set_tail);
        let resolved_local_bind = match raw_local_bind {
            Some(s) if s.starts_with("@ret:") => resolve_fn_ret(&s[5..]),
            Some(s) if s.starts_with("@field:") => resolve_field_ty(&s[7..]),
            Some(s) if s.starts_with('@') => None,
            other => other.map(str::to_string),
        };
        let inferred_type = resolved_local_bind
            .or_else(|| resolve_field_ty(set_tail))
            .or_else(|| resolve_fn_ret(set_tail));
        if let Some(type_name) = inferred_type {
            let clean_type = type_name
                .split('<')
                .next()
                .unwrap_or(&type_name)
                .trim()
                .rsplit_cc()
                .next()
                .unwrap_or(&type_name)
                .to_string();
            if let Some(list) =
                syms_by_type_method.get(&(clean_type.as_str(), callee_name.as_str()))
            {
                for dst in list {
                    let lang_ok = file_by_id
                        .get(&dst.file_id)
                        .map(|f| languages_compatible(src_file.language, f.language))
                        .unwrap_or(false);
                    if lang_ok && py_setter_ids.contains(&dst.id) {
                        set_hits.push((*dst, 0.94, "py_property_setter_typed"));
                    }
                }
            }
            if set_hits.is_empty() {
                for dst in resolve_in_ancestors(
                    &clean_type,
                    callee_name,
                    *file_id,
                    file_imports,
                    &supertypes_by_class,
                    &class_bases,
                    &syms_by_type_method,
                    &file_by_id,
                ) {
                    let lang_ok = file_by_id
                        .get(&dst.file_id)
                        .map(|f| languages_compatible(src_file.language, f.language))
                        .unwrap_or(false);
                    if lang_ok && py_setter_ids.contains(&dst.id) {
                        set_hits.push((dst, 0.90, "py_property_setter_typed_inherited"));
                    }
                }
            }
        }
    }

    for (dst, weight, reason) in set_hits {
        if Some(dst.id) == src_sym_id {
            continue;
        }
        edges.push(ResolvedEdge {
            src_file_id: *file_id,
            dst_file_id: dst.file_id,
            src_symbol_id: src_sym_id,
            dst_symbol_id: Some(dst.id),
            kind: EdgeKind::References,
            weight,
            line: Some(*line),
            detail: Cow::Borrowed(reason),
        });
        if src_is_test {
            let dst_is_test = dst.is_test
                || file_by_id
                    .get(&dst.file_id)
                    .map(|f| f.is_test)
                    .unwrap_or(false);
            if !dst_is_test {
                edges.push(ResolvedEdge {
                    src_file_id: *file_id,
                    dst_file_id: dst.file_id,
                    src_symbol_id: src_sym_id,
                    dst_symbol_id: Some(dst.id),
                    kind: EdgeKind::TestOf,
                    weight: 0.90,
                    line: Some(*line),
                    detail: Cow::Borrowed("test_property_write"),
                });
            }
        }
    }
    results.set(CallResult::NoType);
    continue;
}

// Dedicated lexical-only path for TS/JS value references (`setTimeout(useLater, 10)`,
// `{ value: drainBuffer }`, `providers: [CatsService]`, `this.onEvent`).
// Emits `EdgeKind::References` at weight 0.78 (< 0.80 cycle gate) and NEVER uses global fallback.
if receiver.as_deref() == Some("@val")
    || receiver
        .as_deref()
        .map(|r| r.starts_with("@val:"))
        .unwrap_or(false)
{
    let mut val_hits: Vec<(&ResolverSymbol, f64, &'static str)> = Vec::new();
    let lookup_fn_scope_bind = |var: &str| -> Option<&str> {
        if let Some(&v) = fn_local_binds.and_then(|m| m.get(var)) {
            return Some(v);
        }
        if let Some(scopes) = file_fn_scopes {
            let mut cur: &str = caller_qname.as_str();
            while let Some((parent, _)) = cur.rsplit_once_cc() {
                if let Some(&v) = scopes.get(parent).and_then(|m| m.get(var)) {
                    return Some(v);
                }
                cur = parent;
            }
        }
        None
    };
    if let Some(val_recv_raw) = receiver.as_deref().and_then(|r| r.strip_prefix("@val:")) {
        let val_recv = val_recv_raw
            .trim()
            .trim_start_lit("this.")
            .trim_start_lit("self.");
        let val_tail = val_recv.rsplit('.').next().unwrap_or(val_recv);
        let caller_owner = owner_caller
            .rsplit_once_cc()
            .or_else(|| owner_caller.rsplit_once('.'))
            .map(|(o, _)| o.to_string());
        if matches!(val_recv_raw, "this" | "self" | "cls") {
            if let Some(owner) = caller_owner.as_deref() {
                if let Some(cls) = sym_by_file_qname.get(&(*file_id, owner)) {
                    if let Some(mlist) =
                        methods_by_class_id.get(&(cls.id, callee_name.as_str()))
                    {
                        for dst in mlist {
                            if Some(dst.id) != src_sym_id
                                && !(src_file.language == Language::Python
                                    && py_property_ids.contains(&dst.id))
                            {
                                val_hits.push((*dst, 0.78, "bound_method_ref"));
                            }
                        }
                    }
                }
                if val_hits.is_empty() {
                    for dst in resolve_in_ancestors(
                        owner,
                        callee_name,
                        *file_id,
                        file_imports,
                        &supertypes_by_class,
                        &class_bases,
                        &syms_by_type_method,
                        &file_by_id,
                    ) {
                        if Some(dst.id) != src_sym_id
                            && !(src_file.language == Language::Python
                                && py_property_ids.contains(&dst.id))
                        {
                            val_hits.push((dst, 0.78, "bound_method_ref"));
                        }
                    }
                }
            }
        } else if let Some((dst_fid, orig_name)) =
            file_imp_binds.and_then(|m| m.get(val_tail))
        {
            if let Some(orig) = orig_name {
                if let Some(list) =
                    syms_by_type_method.get(&(orig, callee_name.as_str()))
                {
                    for dst in list.iter().filter(|s| s.file_id == dst_fid) {
                        val_hits.push((*dst, 0.78, "ts_value_ref"));
                    }
                }
            }
            if val_hits.is_empty() {
                if let Some(list) =
                    syms_by_file_name.get(&(dst_fid, callee_name.as_str()))
                {
                    for dst in list {
                        if matches!(
                            dst.kind,
                            SymbolKind::Function | SymbolKind::Class | SymbolKind::Constant
                        ) {
                            val_hits.push((*dst, 0.78, "ts_value_ref"));
                        }
                    }
                } else if let Some((_rfid, rsid)) = resolve_through_barrels(
                    dst_fid,
                    callee_name,
                    &syms_by_file_name,
                    &barrel_star,
                    &barrel_named,
                    barrel_cache,
                ) {
                    if let Some(dst) = sym_by_id.get(&rsid) {
                        if matches!(
                            dst.kind,
                            SymbolKind::Function | SymbolKind::Class | SymbolKind::Constant
                        ) {
                            val_hits.push((*dst, 0.78, "ts_value_ref"));
                        }
                    }
                }
            }
        } else if let Some(ty) = lookup_recv_bind(val_tail)
            .filter(|t| !t.starts_with('@'))
            .or_else(|| {
                caller_owner
                    .as_ref()
                    .and_then(|o| field_type_by_owner.get(&(o.as_str(), val_tail)).copied())
            })
            .or_else(|| {
                // Same-file or imported class static method passed by value
                // (e.g. `.map(HelpReplFn.buildHelpMessage)` inside `help-repl-fn.ts`)
                if val_tail
                    .chars()
                    .next()
                    .map(|c| c.is_ascii_uppercase())
                    .unwrap_or(false)
                {
                    Some(val_tail)
                } else {
                    None
                }
            })
        {
            if let Some(cls) = sym_by_file_qname.get(&(*file_id, ty)) {
                if let Some(mlist) =
                    methods_by_class_id.get(&(cls.id, callee_name.as_str()))
                {
                    for dst in mlist {
                        if Some(dst.id) != src_sym_id {
                            val_hits.push((*dst, 0.78, "ts_bound_method_ref"));
                        }
                    }
                }
            }
            if val_hits.is_empty() {
                if let Some(list) = syms_by_type_method.get(&(ty, callee_name.as_str()))
                {
                    let scoped: Vec<&&ResolverSymbol> = list
                        .iter()
                        .filter(|s| {
                            Some(s.id) != src_sym_id
                                && (s.file_id == *file_id
                                    || file_imports
                                        .map(|imps| imps.contains(&s.file_id))
                                        .unwrap_or(false))
                        })
                        .collect();
                    if scoped.len() == 1 {
                        val_hits.push((*scoped[0], 0.78, "ts_bound_method_ref"));
                    }
                }
            }
            if val_hits.is_empty() {
                for dst in resolve_in_ancestors(
                    &ty,
                    callee_name,
                    *file_id,
                    file_imports,
                    &supertypes_by_class,
                    &class_bases,
                    &syms_by_type_method,
                    &file_by_id,
                ) {
                    if Some(dst.id) != src_sym_id {
                        val_hits.push((dst, 0.78, "ts_bound_method_ref"));
                    }
                }
            }
        }
    } else {
        // Bare value reference (`setTimeout(useLater, 10)`, `{ value: drainBuffer }`,
        // `onClick={handleToggleExpand}`): resolve `@fn:` nested locals lexically, and
        // skip other local parameter/variable shadows.
        match lookup_fn_scope_bind(callee_name) {
            Some(ref tag) if tag.starts_with("@fn:") => {
                let target_q = &tag[4..];
                if let Some(dst) = sym_by_file_qname.get(&(*file_id, target_q)) {
                    if Some(dst.id) != src_sym_id {
                        val_hits.push((*dst, 0.78, "local_fn_ref"));
                    }
                }
            }
            // `const { CreateUsecase } = await createFixture()`: a value-destructured key may
            // name a declaration nested in a same-file factory that returns it. Follow the KEY
            // to nested same-file declarations only (never the caller's own closures); no
            // top-level or cross-file name lookup.
            // An array element (`@destr:[]<name><-<fn>`) follows its own name here only when this
            // file declares the hook it came from; otherwise it is skipped like `@local:pattern`.
            Some(ref tag)
                if tag.starts_with("@destr:")
                    && destr_value_ref_allowed(&tag["@destr:".len()..], |h| {
                        syms_by_file_name
                            .get(&(*file_id, h))
                            .is_some_and(|list| list.iter().any(|s| s.qualified_name() == h))
                    }) =>
            {
                let (key, _) = split_destr_tag(&tag["@destr:".len()..]);
                let key = key.strip_prefix(crate::parser::TS_ARRAY_ELEM_MARK).unwrap_or(key);
                let hits: Vec<&ResolverSymbol> = syms_by_file_name
                    .get(&(*file_id, key))
                    .map(|list| {
                        list.iter()
                            .copied()
                            .filter(|dst| {
                                matches!(
                                    dst.kind,
                                    SymbolKind::Function
                                        | SymbolKind::Class
                                        | SymbolKind::Constant
                                ) && Some(dst.id) != src_sym_id
                                    && dst.qualified_name().rsplit_once_cc().is_some_and(
                                        |(owner, _)| {
                                            // A `describe:` block is a test scope, not a function
                                            // that could destructure its own closure.
                                            owner
                                                .rsplit_cc()
                                                .next()
                                                .is_some_and(|seg| seg.starts_with("describe:"))
                                                || (caller_qname.as_str() != owner
                                                    && !caller_qname
                                                        .strip_prefix(owner)
                                                        .is_some_and(|rest| rest.starts_with("::")))
                                        },
                                    )
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let (_, hint) = split_destr_tag(&tag["@destr:".len()..]);
                let hits = if (hits.is_empty() || hits.len() > 3)
                    && !tag["@destr:".len()..].starts_with(crate::parser::TS_ARRAY_ELEM_MARK)
                {
                    same_file_factory_hits(
                        *file_id,
                        &[key, callee_name],
                        hint,
                        hint.is_some_and(|h| {
                            file_imp_binds.is_some_and(|m| m.contains_key(h))
                                || ts_external_bindings
                                    .get(file_id)
                                    .is_some_and(|s| s.contains(h))
                        }),
                        src_sym_id,
                        &syms_by_file_name,
                        &nested_by_file,
                    )
                } else {
                    hits
                };
                if hits.len() <= 3 {
                    for dst in hits {
                        val_hits.push((dst, 0.78, "ts_value_ref"));
                    }
                }
            }
            Some(_) => {}
            None => {
                if let Some((dst_fid, orig_name)) =
                    file_imp_binds.and_then(|m| m.get(callee_name.as_str()))
                {
                    let target_name = orig_name.as_deref().unwrap_or(callee_name);
                    if let Some(list) =
                        syms_by_file_name.get(&(dst_fid, target_name))
                    {
                        for dst in list {
                            if matches!(
                                dst.kind,
                                SymbolKind::Function | SymbolKind::Class | SymbolKind::Constant
                            ) {
                                val_hits.push((*dst, 0.78, "ts_value_ref"));
                            }
                        }
                    } else if let Some((_rfid, rsid)) = resolve_through_barrels(
                        dst_fid,
                        target_name,
                        &syms_by_file_name,
                        &barrel_star,
                        &barrel_named,
                        barrel_cache,
                    ) {
                        if let Some(dst) = sym_by_id.get(&rsid) {
                            if matches!(
                                dst.kind,
                                SymbolKind::Function | SymbolKind::Class | SymbolKind::Constant
                            ) {
                                val_hits.push((*dst, 0.78, "ts_value_ref"));
                            }
                        }
                    }
                }
                if val_hits.is_empty() {
                    if let Some(list) = syms_by_file_name.get(&(*file_id, callee_name.as_str()))
                    {
                        for dst in list {
                            if matches!(
                                dst.kind,
                                SymbolKind::Function | SymbolKind::Class | SymbolKind::Constant
                            ) && Some(dst.id) != src_sym_id
                                && !(*line >= dst.start_line && *line <= dst.end_line)
                            {
                                val_hits.push((*dst, 0.78, "ts_value_ref"));
                            }
                        }
                    }
                }
            }
        }
    }

    for (dst, weight, reason) in val_hits {
        if Some(dst.id) == src_sym_id {
            continue;
        }
        edges.push(ResolvedEdge {
            src_file_id: *file_id,
            dst_file_id: dst.file_id,
            src_symbol_id: src_sym_id,
            dst_symbol_id: Some(dst.id),
            kind: EdgeKind::References,
            weight,
            line: Some(*line),
            detail: Cow::Borrowed(reason),
        });
        if src_is_test {
            let dst_is_test = dst.is_test
                || file_by_id
                    .get(&dst.file_id)
                    .map(|f| f.is_test)
                    .unwrap_or(false);
            if !dst_is_test {
                edges.push(ResolvedEdge {
                    src_file_id: *file_id,
                    dst_file_id: dst.file_id,
                    src_symbol_id: src_sym_id,
                    dst_symbol_id: Some(dst.id),
                    kind: EdgeKind::TestOf,
                    weight: 0.90,
                    line: Some(*line),
                    detail: Cow::Borrowed("test_value_ref"),
                });
            }
        }
    }
    results.set(CallResult::Reference);
    continue;
}

// Dedicated lexical-only path for Python Celery task invocations (`task.delay(...)`,
// `task.apply_async(...)`, `task.s(...)`, `task.si(...)`, `tasks_mod.task.delay(...)`).
// Links strictly to imported or same-file `Function` symbols so regular `.delay()` methods
// on class instances are unaffected.
if receiver.as_deref() == Some("@py_task")
    || receiver
        .as_deref()
        .map(|r| r.starts_with("@py_task:"))
        .unwrap_or(false)
{
    let mut task_hits: Vec<&ResolverSymbol> = Vec::new();
    if let Some(mod_raw) = receiver.as_deref().and_then(|r| r.strip_prefix("@py_task:")) {
        let mod_tail = mod_raw.trim().rsplit('.').next().unwrap_or(mod_raw.trim());
        if let Some((dst_fid, _)) = file_imp_binds.and_then(|m| m.get(mod_tail)) {
            if let Some(list) = syms_by_file_name.get(&(dst_fid, callee_name.as_str())) {
                for dst in list {
                    if dst.kind == SymbolKind::Function && Some(dst.id) != src_sym_id {
                        task_hits.push(*dst);
                    }
                }
            } else if let Some((_rfid, rsid)) = resolve_through_barrels(
                dst_fid,
                callee_name,
                &syms_by_file_name,
                &barrel_star,
                &barrel_named,
                barrel_cache,
            ) {
                if let Some(dst) = sym_by_id.get(&rsid) {
                    if dst.kind == SymbolKind::Function && Some(dst.id) != src_sym_id {
                        task_hits.push(*dst);
                    }
                }
            }
        }
    } else {
        if let Some((dst_fid, orig_name)) = file_imp_binds.and_then(|m| m.get(callee_name.as_str()))
        {
            let target_name = orig_name.as_deref().unwrap_or(callee_name);
            if let Some(list) = syms_by_file_name.get(&(dst_fid, target_name))
            {
                for dst in list {
                    if dst.kind == SymbolKind::Function && Some(dst.id) != src_sym_id {
                        task_hits.push(*dst);
                    }
                }
            } else if let Some((_rfid, rsid)) = resolve_through_barrels(
                dst_fid,
                target_name,
                &syms_by_file_name,
                &barrel_star,
                &barrel_named,
                barrel_cache,
            ) {
                if let Some(dst) = sym_by_id.get(&rsid) {
                    if dst.kind == SymbolKind::Function && Some(dst.id) != src_sym_id {
                        task_hits.push(*dst);
                    }
                }
            }
        }
        if task_hits.is_empty() {
            if let Some(list) = syms_by_file_name.get(&(*file_id, callee_name.as_str())) {
                for dst in list {
                    if dst.kind == SymbolKind::Function && Some(dst.id) != src_sym_id {
                        task_hits.push(*dst);
                    }
                }
            }
        }
    }

    for dst in task_hits {
        edges.push(ResolvedEdge {
            src_file_id: *file_id,
            dst_file_id: dst.file_id,
            src_symbol_id: src_sym_id,
            dst_symbol_id: Some(dst.id),
            kind: EdgeKind::Calls,
            weight: 0.96,
            line: Some(*line),
            detail: Cow::Borrowed("celery_task_call"),
        });
        if src_is_test {
            let dst_is_test = dst.is_test
                || file_by_id
                    .get(&dst.file_id)
                    .map(|f| f.is_test)
                    .unwrap_or(false);
            if !dst_is_test {
                edges.push(ResolvedEdge {
                    src_file_id: *file_id,
                    dst_file_id: dst.file_id,
                    src_symbol_id: src_sym_id,
                    dst_symbol_id: Some(dst.id),
                    kind: EdgeKind::TestOf,
                    weight: 0.92,
                    line: Some(*line),
                    detail: Cow::Borrowed("test_celery_task_call"),
                });
            }
        }
    }
    results.set(CallResult::Reference);
    continue;
}

let mut resolved: Vec<(&ResolverSymbol, f64, &'static str)> = Vec::new();
let mut is_self_recv_call = false;
let mut has_known_external_type = false;
// The veto above came only from a receiver typed by its name alone (a field of the same
// name elsewhere): it still blocks the guessing fallbacks, but not a method name that is
// unique in the repo (`cmd.assert_exit_code(2)` where some struct has `cmd: Command`).
let mut external_type_is_guess = false;
// A local object literal or function, not a library type.
let mut local_object = false;
// The unknown type may be something of the repo after all (see `names_library_type`).
let mut external_type_unproven = false;
let type_from_receiver = std::cell::Cell::new(false);
// Java same-arity overloads of the receiver's class (at most three), linked as ambiguous
// when no other tier resolves the call.
let mut java_overloads: Vec<&ResolverSymbol> = Vec::new();
let mut java_own_overloads = false;
// The Java overload the argument types prove, when the call shows them.
let java_pick = |cands: &[&ResolverSymbol]| -> Option<usize> {
    let hints = call_labels.as_deref()?.strip_prefix("@jargs:")?;
    let hints: Vec<&str> = hints.split(',').collect();
    let types = crate::java_overload::JavaTypes {
        supertypes: &|c| supertypes_by_class.get(c),
        is_repo_class: &|c| known_class_names.contains(c),
    };
    let params: Vec<_> = cands.iter().map(|m| java_overload_params.get(&m.id)).collect();
    types.pick(&params, &hints)
};
// Receiver is `@member:<T>` (`const env = server.environments.ssr`, `server: T`): a property
// value of a `T`. Typed and field-inference tiers still apply (`const c = runner.hmrClient` ->
// `HMRClient`); the untyped guess from imported files is dropped when it would pick a method of
// `T` itself (a property of a `ViteDevServer` is not a `ViteDevServer`).
let mut recv_member_root: Option<String> = None;
// Track the static receiver type `T` (exact `sym_id` when lexically resolved, plus short name)
// so inherited method lookup and polymorphic override dispatch stay strictly scoped to `T`!
let mut dispatch_type: Option<String> = None;
let mut dispatch_class_id: Option<i64> = None;
// The receiver's type is declared: it does not come from a name alone.
let mut type_is_declared = false;
// The result for a call on a name imported from a module that was not found.
let outside = |names: &[&str]| {
    let unsure = unsure_bindings.get(file_id).is_some_and(|s| names.iter().any(|name| s.contains(name)));
    if unsure { CallResult::OutsideGuess } else { CallResult::Outside }
};
// The class of a `super.save()`.
let mut super_of: Option<i64> = None;

if kt_infix {
    // Resolved only by the Kotlin extension tier.
} else if let Some(recv_raw) = receiver {
    // Go `routes[]`: an element of `routes` (see the parser), typed by the element type.
    let go_elem_recv = src_file.language == Language::Go && recv_raw.ends_with("[]");
    let recv_raw = if go_elem_recv { StrRef(&recv_raw[..recv_raw.len() - 2]) } else { recv_raw };
    let recv = recv_raw
        .trim()
        .trim_start_lit("this.")
        .trim_start_lit("self.")
        .trim_end_lit("::");
    let recv_tail = recv
        .rsplit('.')
        .next()
        .unwrap_or(recv)
        .rsplit_cc()
        .next()
        .unwrap_or(recv);

    // Attribute writers are declarations in the outline, but callable on assignment.
    if src_file.language == Language::Ruby && callee_name.ends_with('=') {
        let owner = if recv_tail == "self" {
            owner_caller.rsplit_cc().nth(1).unwrap_or("")
        } else {
            recv_tail
        };
        if let Some(methods) = syms_by_type_method.get(&(owner, callee_name.as_str())) {
            let mut writers = methods.iter().copied().filter(|s| {
                file_by_id.get(&s.file_id).is_some_and(|f| f.language == Language::Ruby)
            });
            if let (Some(writer), None) = (writers.next(), writers.next()) {
                resolved.push((writer, 0.94, "ruby_writer"));
            }
        }
    }

    // 2a: `self.method()`, `this.method()`, `cls.method()`, `super().method()`, C# `base.method()`,
    // PHP `parent::method()` / `static::method()`. In Ruby `super` is a call itself, and
    // `super.merge(x)` is one on its result.
    let is_super_recv = (recv_raw == "super" && src_file.language != Language::Ruby)
        || recv_raw.starts_with("super(")
        || (src_file.language == Language::CSharp && recv_raw == "base")
        || (src_file.language == Language::Php && recv_raw == "parent" && !recv_is_call);
    if recv_raw == "self"
        || recv_raw == "this"
        || recv_raw == "Self"
        || recv_raw == "cls"
        || (src_file.language == Language::Php && recv_raw == "static")
    {
        is_self_recv_call = true;
        // Kotlin's `this` may be the receiver of a lambda.
        type_is_declared = src_file.language != Language::Kotlin;
        let enclosing_owner = owner_caller
            .rsplit_once_cc()
            .or_else(|| owner_caller.rsplit_once('.'))
            .map(|(o, _)| o);
        if let Some(owner) = enclosing_owner {
            let owner_short = owner
                .rsplit_cc()
                .next()
                .unwrap_or(owner)
                .rsplit('.')
                .next()
                .unwrap_or(owner);
            dispatch_type = Some(owner_short.to_string());
            let self_cls = sym_by_file_qname
                .get(&(*file_id, owner))
                .copied()
                .filter(|s| is_class_like(s));
            if let Some(cls) = self_cls {
                dispatch_class_id = Some(cls.id);
            }
            let candidate_qname_colon = format!("{}::{}", owner, callee_name);
            let candidate_qname_dot = format!("{}.{}", owner, callee_name);
            // Every same-file overload: Swift picks by argument labels below.
            if matches!(
                src_file.language,
                Language::Java | Language::CSharp | Language::Cpp | Language::Swift
            ) {
                if let Some(list) = syms_by_file_name.get(&(*file_id, callee_name.as_str())) {
                    for dst in list {
                        if (dst.qualified_name() == candidate_qname_colon
                            || dst.qualified_name() == candidate_qname_dot)
                            && (src_file.language == Language::Swift
                                || arg_count.map_or(true, |k| dst.matches_arity(k)))
                        {
                            resolved.push((*dst, 0.96, "self_method"));
                        }
                    }
                }
            }
            if resolved.is_empty() {
                if let Some(dst) = sym_by_file_qname.get(&(*file_id, candidate_qname_colon.as_str()))
                    .or_else(|| sym_by_file_qname.get(&(*file_id, candidate_qname_dot.as_str())))
                {
                    resolved.push((*dst, 0.96, "self_method"));
                }
            }
            if resolved.is_empty() {
                // Split-file `impl MyType` / reopened class / extension blocks in languages that support them
                if matches!(
                    src_file.language,
                    Language::Rust
                        | Language::Go
                        | Language::CSharp
                        | Language::Cpp
                        | Language::Ruby
                        | Language::Kotlin
                        | Language::Swift
                ) {
                    if let Some(list) = syms_by_type_method
                        .get(&(owner_short, callee_name.as_str()))
                    {
                        let src_crate = rust_crate_prefix(&src_file.path);
                        let same_lang: Vec<&&ResolverSymbol> = list
                            .iter()
                            .filter(|s| {
                                extension_visible(s.file_id)
                                    && Some(s.id) != src_sym_id
                                    && file_by_id
                                        .get(&s.file_id)
                                        .map(|f| {
                                            languages_compatible(
                                                src_file.language,
                                                f.language,
                                            ) && (src_file.language != Language::Rust
                                                || rust_ws.can_reach(
                                                    &src_file.path,
                                                    &f.path,
                                                    src_is_test,
                                                ))
                                        })
                                        .unwrap_or(false)
                            })
                            .collect();
                        let same_crate: Vec<&&ResolverSymbol> = if let Some(sc) = src_crate {
                            same_lang
                                .iter()
                                .copied()
                                .filter(|s| {
                                    file_by_id
                                        .get(&s.file_id)
                                        .and_then(|f| rust_crate_prefix(&f.path))
                                        == Some(sc)
                                })
                                .collect()
                        } else {
                            Vec::new()
                        };
                        let chosen: &[&&ResolverSymbol] = if !same_crate.is_empty() {
                            &same_crate
                        } else {
                            &same_lang
                        };
                        if !chosen.is_empty() && chosen.len() <= 3 {
                            for dst in chosen {
                                resolved.push((**dst, 0.95, "split_impl_self_method"));
                            }
                        }
                    }
                }
                if resolved.is_empty() {
                    if let Some(cls) = self_cls {
                        for dst in resolve_method_in_base_ids(cls.id, callee_name) {
                            resolved.push((dst, 0.94, "inherited_self_method"));
                        }
                    } else {
                        for dst in resolve_in_ancestors(
                            owner,
                            callee_name,
                            *file_id,
                            file_imports,
                            &supertypes_by_class,
                            &class_bases,
                            &syms_by_type_method,
                            &file_by_id,
                        ) {
                            resolved.push((dst, 0.94, "inherited_self_method"));
                        }
                    }
                }
            }
        } else if let Some(list) = syms_by_file_name.get(&(*file_id, callee_name.as_str())) {
            // Only fall back to same-file match when caller has NO enclosing class
            for dst in list {
                if Some(dst.id) != src_sym_id {
                    resolved.push((*dst, 0.90, "same_file_self"));
                }
            }
        }
    } else if is_super_recv {
        if let Some((owner, _)) = owner_caller
            .rsplit_once_cc()
            .or_else(|| owner_caller.rsplit_once('.'))
        {
            if let Some(cls) = sym_by_file_qname.get(&(*file_id, owner)) {
                for dst in resolve_method_in_base_ids(cls.id, callee_name) {
                    resolved.push((dst, 0.95, "super_method"));
                }
                super_of = Some(cls.id);
            }
            if resolved.is_empty() {
                for dst in resolve_in_ancestors(
                    owner,
                    callee_name,
                    *file_id,
                    file_imports,
                    &supertypes_by_class,
                    &class_bases,
                    &syms_by_type_method,
                    &file_by_id,
                ) {
                    resolved.push((dst, 0.95, "super_method"));
                }
            }
        }
    }

    // Only the base has the method, never something of that name elsewhere.
    has_known_external_type |= anon_super == Some("");

    // 2a-ter: Python unresolved / external module guard (`from unknown_pkg import schema; schema.int_schema()`):
    // when the receiver before the dot is an imported module/symbol whose target file could not be resolved
    // in the repo, leave the call unresolved instead of letting it fall through to Priority 2d/5 and match
    // an unrelated same-named function or method!
    if resolved.is_empty()
        && !is_super_recv
        && !is_self_recv_call
        && src_file.language == Language::Python
    {
        let first_seg = recv_raw.trim().split('.').next().unwrap_or("");
        let is_py_ext = py_external_bindings
            .get(file_id)
            .map(|s| s.contains(first_seg) || s.contains(recv_tail))
            .unwrap_or(false);
        let has_local_shadow = file_imp_binds
            .and_then(|m| m.get(first_seg).or_else(|| m.get(recv_tail)))
            .is_some()
            || lookup_local_bind(first_seg).is_some()
            || lookup_local_bind(recv_tail).is_some();
        if is_py_ext && !has_local_shadow {
            results.set(outside(&[first_seg, recv_tail]));
            continue;
        }
    }
    if resolved.is_empty()
        && !is_super_recv
        && !is_self_recv_call
        && matches!(
            src_file.language,
            Language::TypeScript | Language::Tsx | Language::JavaScript
        )
    {
        let first_seg = recv_raw.trim().split('.').next().unwrap_or("");
        let is_ts_ext = ts_external_bindings
            .get(file_id)
            .map(|s| s.contains(first_seg) || s.contains(recv_tail))
            .unwrap_or(false);
        let has_local_shadow = file_imp_binds
            .and_then(|m| m.get(first_seg).or_else(|| m.get(recv_tail)))
            .is_some()
            || lookup_recv_bind(first_seg).is_some()
            || lookup_recv_bind(recv_tail).is_some();
        if is_ts_ext && !has_local_shadow {
            results.set(outside(&[first_seg, recv_tail]));
            continue;
        }
    }

    // 2a-bis: Rust external / stdlib module guard (`std::fs::remove_file`, `fs::remove_file`,
    // `core::mem::take`, `alloc::...`, or any external `use` recorded in `rust_external_bindings`)
    // + inline `::`-qualified local module calls (`crate::images::cleanup()`, `other_crate::mod::fn()`).
    if resolved.is_empty() && !is_super_recv && src_file.language == Language::Rust {
        let clean_mod_recv = recv_raw
            .trim()
            .trim_start_lit("::")
            .trim_end_lit("::");
        let first_seg = clean_mod_recv.split("::").next().unwrap_or("");
        // A module is written with `::` (`env::`); a plain lower-case name (`env`) is a value.
        let is_value = !recv_raw.contains("::") && recv_raw.starts_with(|c: char| c.is_ascii_lowercase() || c == '_');
        let is_rust_stdlib_root = matches!(first_seg, "std" | "core" | "alloc");
        let is_rust_stdlib_mod = matches!(
            recv_tail,
            "fs" | "io"
                | "env"
                | "mem"
                | "ptr"
                | "cmp"
                | "fmt"
                | "str"
                | "slice"
                | "sync"
                | "thread"
                | "time"
                | "path"
                | "net"
                | "process"
                | "ffi"
                | "os"
                | "pin"
                | "task"
                | "future"
                | "iter"
                | "ops"
                | "convert"
                | "marker"
                | "cell"
                | "rc"
                | "collections"
                | "hash"
                | "num"
                | "char"
                | "f32"
                | "f64"
        );
        let has_local_shadow = file_imp_binds
            .and_then(|m| m.get(recv_tail))
            .is_some()
            || fn_local_binds
                .and_then(|m| m.get(recv_tail))
                .is_some()
            || mod_local_binds
                .and_then(|m| m.get(recv_tail))
                .is_some();
        let is_ext_binding = rust_external_bindings
            .get(file_id)
            .map(|s| s.contains(recv_tail) || s.contains(first_seg))
            .unwrap_or(false);
        // Multi-segment lowercase external crate path written inline without `use`
        // (e.g. `serde_json::Map::new()`, `tokio::task::spawn(...)`): `first_seg` is lowercase,
        // NOT `crate`/`self`/`super`, NOT a workspace crate, and NOT a local/imported module.
        let first_is_lower = first_seg
            .chars()
            .next()
            .map(|c| c.is_ascii_lowercase())
            .unwrap_or(false);
        let is_inline_ext_crate = clean_mod_recv.contains("::")
            && first_is_lower
            && !matches!(first_seg, "crate" | "self" | "super")
            && !rust_crates.contains_key(first_seg)
            && !file_imp_binds
                .and_then(|m| m.get(first_seg))
                .is_some()
            && resolve_rust_exact_submodule(src_file, first_seg, &path_to_id, &rust_crates)
                .is_none();
        if (is_rust_stdlib_root && !is_value)
            || is_inline_ext_crate
            || (!has_local_shadow && !is_value && (is_ext_binding || is_rust_stdlib_mod))
        {
            results.set(CallResult::Outside);
            continue;
        }

        // Inline `::`-qualified local Rust module call (`crate::images::cleanup()`,
        // `my_crate::cleanup()`, OR sibling/child module `state::zooms_from_json()`)
        let is_rust_scoped_mod_call = recv_raw.contains("::") || rust_crates.contains_key(first_seg);
        if is_rust_scoped_mod_call {
            // Prefer explicit `use` / `mod` binding first when single-segment (`state::foo()`),
            // otherwise resolve the scoped module path directly!
            let inline_dst_fid = if !clean_mod_recv.contains("::") {
                file_imp_binds
                    .and_then(|m| m.get(clean_mod_recv))
                    .map(|(fid, _)| fid)
                    .or_else(|| {
                        resolve_rust_exact_submodule(
                            src_file,
                            clean_mod_recv,
                            &path_to_id,
                            &rust_crates,
                        )
                    })
            } else {
                resolve_module_to_file(
                    src_file,
                    clean_mod_recv,
                    &path_to_id,
                    &stem_to_ids,
                    &file_by_id,
                    &tsconfig,
                    &rust_crates,
                    &py_roots,
                    &all_path_segments,
                    &php_classes,
                    &declared,
                )
            };
            if let Some(dst_fid) = inline_dst_fid {
                let tail_is_type = recv_tail
                    .chars()
                    .next()
                    .map(|c| c.is_ascii_uppercase())
                    .unwrap_or(false);
                let type_suffix = format!("{}::{}", recv_tail, callee_name);
                let type_suffix_colon = format!("::{}", type_suffix);
                if tail_is_type {
                    // Type-qualified call (`crate::saved::SavedFilter::from_json(...)`):
                    // match ONLY `Type::method` (`SymbolKind::Method`), never bare free `fn`!
                    if let Some(list) =
                        syms_by_file_name.get(&(dst_fid, callee_name.as_str()))
                    {
                        for dst in list {
                            if dst.qualified_name() == type_suffix
                                || dst.qualified_name().ends_with(&type_suffix_colon)
                            {
                                resolved.push((*dst, 0.98, "rust_inline_mod_call"));
                            }
                        }
                    }
                } else {
                    // Module-qualified call (`saved::from_json(...)`, `crate::images::cleanup(...)`):
                    // match ONLY module-level free functions / non-methods, NEVER `Type::method`!
                    if let Some((real_fid, real_sid)) = resolve_through_barrels(
                        dst_fid,
                        callee_name,
                        &syms_by_file_name,
                        &barrel_star,
                        &barrel_named,
                        barrel_cache,
                    ) {
                        if let Some(list) =
                            syms_by_file_name.get(&(real_fid, callee_name.as_str()))
                        {
                            for dst in list {
                                if dst.id == real_sid && dst.kind != SymbolKind::Method {
                                    resolved.push((*dst, 0.98, "rust_inline_mod_call"));
                                }
                            }
                        }
                        if resolved.is_empty() {
                            if let Some(dst) = sym_by_id
                                .get(&real_sid)
                                .copied()
                                .filter(|s| s.kind != SymbolKind::Method)
                            {
                                resolved.push((dst, 0.98, "rust_inline_mod_call"));
                            }
                        }
                    }
                    if resolved.is_empty() {
                        if let Some(list) =
                            syms_by_file_name.get(&(dst_fid, callee_name.as_str()))
                        {
                            for dst in list {
                                if dst.kind != SymbolKind::Method {
                                    resolved.push((*dst, 0.97, "rust_inline_mod_call"));
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // 2b: Receiver is an imported module/namespace alias (`store.all_files()`, `transaction.atomic()`),
    // OR an imported Go package (`head.Open()`, `router.New()`), OR an imported class/singleton
    if resolved.is_empty() && !is_super_recv && src_file.language == Language::Go {
        // Skip calls on Go stdlib / third-party imported packages (`errors.Is`, `filepath.Join`, `time.Duration`)
        // when there is no shadowing local variable with the same name.
        let shadowed_local = fn_local_binds
            .and_then(|m| m.get(recv_tail))
            .is_some();
        if !shadowed_local
            && go_external_pkg_bindings
                .get(file_id)
                .map(|s| s.contains(recv_tail))
                .unwrap_or(false)
        {
            results.set(CallResult::Outside);
            continue;
        }
        if let Some(pkg_fids) = go_pkg_import_bindings
            .get(file_id)
            .and_then(|m| m.get(recv_tail))
        {
            for &dst_fid in pkg_fids {
                if let Some(list) = syms_by_file_name.get(&(dst_fid, callee_name.as_str())) {
                    for dst in list {
                        if dst.exported {
                            resolved.push((*dst, 0.96, "go_imported_pkg_call"));
                        }
                    }
                }
            }
        }
    }
    // Java, Kotlin: a statically imported method or constant is no class. In
    // `transpose.edges()` next to `import static p.Graphs.transpose;`, or in
    // `transpose(g).edges()`, the type comes from the variable or from what the call returns.
    let member_import =
        matches!(src_file.language, Language::Java | Language::Kotlin) && !jvm_class_like(recv_tail);
    if resolved.is_empty() && !is_super_recv && !member_import {
        if let Some(binds) = file_imp_binds {
            if let Some((dst_fid, orig_name)) = binds.get(recv_tail) {
                if let Some(orig) = orig_name {
                    // Imported type/class alias -> `Type::callee_name` inside dst_fid
                    if let Some(list) =
                        syms_by_type_method.get(&(orig, callee_name.as_str()))
                    {
                        for dst in list.iter().filter(|s| s.file_id == dst_fid) {
                            resolved.push((*dst, 0.98, "imported_type_method"));
                        }
                    }
                    // Inherited method on an imported subclass (`ModelProviderID(x).to_string()` ->
                    // `GenericProviderID::to_string`) via resolved base class IDs / supertypes!
                    if resolved.is_empty() {
                        let imp_cls = syms_by_file_name
                            .get(&(dst_fid, orig))
                            .and_then(|l| l.iter().copied().find(|s| is_class_like(s)))
                            .or_else(|| {
                                resolve_through_barrels(
                                    dst_fid,
                                    orig,
                                    &syms_by_file_name,
                                    &barrel_star,
                                    &barrel_named,
                                    barrel_cache,
                                )
                                .and_then(|(_, rsid)| sym_by_id.get(&rsid).copied())
                                .filter(|s| is_class_like(s))
                            });
                        if let Some(cls) = imp_cls {
                            for dst in resolve_method_in_base_ids(cls.id, callee_name) {
                                resolved.push((dst, 0.94, "imported_type_inherited_method"));
                            }
                            if resolved.is_empty() {
                                for dst in resolve_in_ancestors(
                                    orig,
                                    callee_name,
                                    cls.file_id,
                                    defining_imports(&cls.file_id),
                                    &supertypes_by_class,
                                    &class_bases,
                                    &syms_by_type_method,
                                    &file_by_id,
                                ) {
                                    resolved.push((
                                        dst,
                                        0.92,
                                        "imported_type_inherited_method",
                                    ));
                                }
                            }
                        }
                    }
                    // Imported compound-component / static member alias
                    // (`Menu.Item = MenuItem` or `Object.assign(DropdownMenu, { Item: DropdownMenuItem })`)
                    if resolved.is_empty() {
                        if let Some(member_target) = member_bindings
                            .get(&dst_fid)
                            .and_then(|fm| fm.get(orig))
                            .and_then(|m| m.get(callee_name.as_str()))
                        {
                            if let Some(list) = syms_by_file_name
                                .get(&(dst_fid, member_target))
                            {
                                for dst in list {
                                    if !matches!(
                                        dst.kind,
                                        SymbolKind::Method
                                            | SymbolKind::Interface
                                            | SymbolKind::TypeAlias
                                    ) {
                                        resolved.push((*dst, 0.98, "compound_member_call"));
                                    }
                                }
                            }
                            if resolved.is_empty() {
                                if let Some((imp_fid, imp_orig)) = import_bindings
                                    .get(&dst_fid)
                                    .or_else(|| defining_scope(&dst_fid).map(|out| &out.imp_binds))
                                    .and_then(|m| m.get(member_target))
                                {
                                    let tname = imp_orig.as_deref().unwrap_or(member_target);
                                    if let Some(list) = syms_by_file_name
                                        .get(&(imp_fid, tname))
                                    {
                                        for dst in list {
                                            if !matches!(
                                                dst.kind,
                                                SymbolKind::Method
                                                    | SymbolKind::Interface
                                                    | SymbolKind::TypeAlias
                                            ) {
                                                resolved.push((
                                                    *dst,
                                                    0.98,
                                                    "compound_member_call",
                                                ));
                                            }
                                        }
                                    } else if let Some((_rfid, rsid)) =
                                        resolve_through_barrels(
                                            imp_fid,
                                            tname,
                                            &syms_by_file_name,
                                            &barrel_star,
                                            &barrel_named,
                                            barrel_cache,
                                        )
                                    {
                                        if let Some(dst) = sym_by_id.get(&rsid) {
                                            resolved.push((
                                                *dst,
                                                0.98,
                                                "compound_member_call",
                                            ));
                                        }
                                    }
                                }
                            }
                        }
                    }
                    // Imported module-level singleton (`from django.apps import apps` -> `apps = Apps(...)`)
                    if resolved.is_empty() {
                        if let Some(singleton_ty) = module_bindings
                            .get(&dst_fid)
                            .and_then(|m| m.get(orig))
                        {
                            if let Some(list) = syms_by_type_method
                                .get(&(singleton_ty, callee_name.as_str()))
                            {
                                let in_dst: Vec<&&ResolverSymbol> =
                                    list.iter().filter(|s| s.file_id == dst_fid).collect();
                                if !in_dst.is_empty() {
                                    for dst in in_dst {
                                        resolved.push((*dst, 0.97, "imported_singleton_method"));
                                    }
                                } else if list.len() <= 3 {
                                    for dst in list {
                                        resolved.push((*dst, 0.92, "imported_singleton_method"));
                                    }
                                }
                            }
                            if resolved.is_empty() {
                                for dst in resolve_in_ancestors(
                                    singleton_ty,
                                    callee_name,
                                    dst_fid,
                                    defining_imports(&dst_fid),
                                    &supertypes_by_class,
                                    &class_bases,
                                    &syms_by_type_method,
                                    &file_by_id,
                                ) {
                                    resolved.push((dst, 0.92, "imported_singleton_inherited"));
                                }
                            }
                        }
                    }
                }
                // A Java file is no namespace: what class `C` and its supertypes lack is not
                // a method of another class in `C`'s file.
                if resolved.is_empty() && src_file.language != Language::Java {
                    let is_rust_mod_ns = src_file.language == Language::Rust
                        && recv_tail
                            .chars()
                            .next()
                            .map(|c| c.is_ascii_lowercase() || c == '_')
                            .unwrap_or(false);
                    if let Some(list) =
                        syms_by_file_name.get(&(dst_fid, callee_name.as_str()))
                    {
                        for dst in list {
                            if is_rust_mod_ns && dst.kind == SymbolKind::Method {
                                continue;
                            }
                            resolved.push((*dst, 0.96, "imported_ns_call"));
                        }
                    } else if let Some((_real_fid, real_sid)) = resolve_through_barrels(
                        dst_fid,
                        callee_name,
                        &syms_by_file_name,
                        &barrel_star,
                        &barrel_named,
                        barrel_cache,
                    ) {
                        if let Some(dst) = sym_by_id.get(&real_sid) {
                            if !(is_rust_mod_ns && dst.kind == SymbolKind::Method) {
                                resolved.push((*dst, 0.96, "imported_ns_barrel"));
                            }
                        }
                    }
                    if resolved.is_empty() {
                        if let Some(list) =
                            escaping_by_file_name.get(&(dst_fid, callee_name.as_str()))
                        {
                            for dst in list {
                                resolved.push((*dst, 0.92, "imported_ns_call"));
                            }
                        }
                    }
                }
            }
        }
    }

    // 2b-bis: Same-file compound-component / static member alias (`Menu.Item = MenuItem; <Menu.Item />`)
    if resolved.is_empty()
        && !is_super_recv
        && !is_self_recv_call
        && matches!(
            src_file.language,
            Language::TypeScript | Language::Tsx | Language::JavaScript
        )
    {
        if let Some(member_target) = member_bindings
            .get(file_id)
            .and_then(|fm| fm.get(recv_tail))
            .and_then(|m| m.get(callee_name.as_str()))
        {
            if let Some(list) =
                syms_by_file_name.get(&(*file_id, member_target))
            {
                for dst in list {
                    if !matches!(
                        dst.kind,
                        SymbolKind::Method | SymbolKind::Interface | SymbolKind::TypeAlias
                    ) {
                        resolved.push((*dst, 0.96, "compound_member_call"));
                    }
                }
            }
            if resolved.is_empty() {
                if let Some((imp_fid, imp_orig)) =
                    file_imp_binds.and_then(|m| m.get(member_target))
                {
                    let tname = imp_orig.as_deref().unwrap_or(member_target);
                    if let Some(list) =
                        syms_by_file_name.get(&(imp_fid, tname))
                    {
                        for dst in list {
                            if !matches!(
                                dst.kind,
                                SymbolKind::Method
                                    | SymbolKind::Interface
                                    | SymbolKind::TypeAlias
                            ) {
                                resolved.push((*dst, 0.96, "compound_member_call"));
                            }
                        }
                    }
                }
            }
        }
    }

    // 2c: Receiver has a per-function local binding (`record -> RecordPayload`),
    // OR a module-level binding, OR a struct/class field type (`self.store -> Store`,
    // `request.payload -> RecordPayload`), OR looks like an UpperCamelCase Type name
    if resolved.is_empty() {
        let caller_owner = owner_caller
            .rsplit_once_cc()
            .or_else(|| owner_caller.rsplit_once('.'))
            .map(|(o, _)| o.to_string());

        let caller_owner_ref = caller_owner.as_deref();
        let resolve_fn_ret = |fname: &str| -> Option<(String, TySource)> {
            recv_types.ret(caller_owner_ref, fname).map(|(t, s)| (t.to_string(), s))
        };
        let resolve_field_ty = |fname: &str| -> Option<(String, TySource)> {
            recv_types.field(caller_owner_ref, fname).map(|(t, s)| (t.to_string(), s))
        };

        // A call result (`$this->compiler()`) is never a local variable.
        let raw_local_bind = if recv_is_call { None } else { lookup_recv_bind(recv_tail) };
        let rust_untyped_local = src_file.language == Language::Rust
            && !recv_raw.contains('.')
            && raw_local_bind.as_deref().is_some_and(|b| b == "@local" || b.starts_with("@chain:"));
        recv_member_root = raw_local_bind
            .as_deref()
            .and_then(|s| s.strip_prefix("@member:"))
            .map(str::to_string);

        // Local object literal (`const mock = { ping: () => 5 }; mock.ping()` or
        // `let catsService = { findAll: () => ['test'] }; catsService.findAll()`):
        // link to the object literal's own method if indexed, and NEVER fall through
        // to class methods with the same name (`Plain::ping`, `CatsService::findAll`)!
        if let Some(ref obj_tag) = raw_local_bind {
            if obj_tag.starts_with("@obj") {
                if let Some(obj_qname) = obj_tag.strip_prefix("@obj:") {
                    let target_q = format!("{}::{}", obj_qname, callee_name);
                    if let Some(dst) = sym_by_file_qname.get(&(*file_id, target_q.as_str())) {
                        resolved.push((*dst, 0.96, "local_object_method"));
                    }
                }
                if resolved.is_empty() {
                    has_known_external_type = true;
                    local_object = true;
                }
            } else if obj_tag.starts_with("@fn:") {
                has_known_external_type = true;
                local_object = true;
            }
        }

        let resolved_local_bind: Option<(String, TySource)> = match raw_local_bind {
            Some(s)
                if s.starts_with("@obj")
                    || s == "@local"
                    || s.starts_with("@fn:")
                    || s.starts_with("@member:") =>
            {
                None
            }
            Some(s) if s.starts_with("@ret:") => resolve_fn_ret(&s[5..]),
            Some(s) if s.starts_with("@field:") => resolve_field_ty(&s[7..]),
            Some(s) if s.starts_with("@chain:") => {
                recv_types.chain(&s["@chain:".len()..]).map(|t| (t.to_string(), TySource::Hierarchy))
            }
            other => other.map(|s| (s.to_string(), TySource::Hierarchy)),
        };

        // Java: the class a chain's last call returns when it is nested in that call's
        // owner (`Tailer.builder()` returns `Tailer::Builder`, not another `Builder`).
        let mut chain_cls: Option<&ResolverSymbol> = None;
        let java_csharp_chain_type: Option<(String, TySource)> = if matches!(
            src_file.language,
            Language::Java
                | Language::CSharp
                | Language::Php
                | Language::Kotlin
                | Language::Swift
        ) && recv_raw.contains('.')
        {
            let mut segs = recv_raw.split('.');
            let first = segs.next().unwrap_or("");
            let mut cur_ty: Option<(String, TySource)> = lookup_recv_bind(first)
                .and_then(|b| {
                    if b.starts_with('@') {
                        None
                    } else {
                        Some((b.to_string(), TySource::Hierarchy))
                    }
                })
                .or_else(|| resolve_field_ty(first))
                // Kotlin `this.deck().rewind()`: a member of the caller's class.
                .or_else(|| {
                    caller_owner_ref
                        .filter(|_| first == "this" && src_file.language == Language::Kotlin)
                        .map(|o| (o.to_string(), TySource::Hierarchy))
                })
                .or_else(|| {
                    if known_class_names.contains(first) {
                        Some((first.to_string(), TySource::Hierarchy))
                    } else {
                        None
                    }
                });
            let mut segs = segs.peekable();
            while let Some(seg) = segs.next() {
                let Some((ref ct, src)) = cur_ty else {
                    break;
                };
                // `IOSpliterator<T>` / `IOComparator<? super T>`: look members up on the raw type.
                let ct_raw = ct.split('<').next().unwrap_or(ct).trim();
                let ct_short = ct_raw.rsplit_cc().next().unwrap_or(ct_raw);
                let ct_short = ct_short.rsplit('.').next().unwrap_or(ct_short);
                // A C# call segment (`Handle()`, or the last one of a call receiver, whose
                // marker is stripped): the method's return type, or an extension
                // method's on this type.
                let call_seg = seg
                    .strip_suffix("()")
                    .or_else(|| (recv_is_call && segs.peek().is_none()).then_some(seg))
                    .filter(|_| matches!(src_file.language, Language::CSharp | Language::Java | Language::Kotlin));
                if let Some(m) = call_seg {
                    let own = (!fn_return_owner_conflicts.contains(&(ct_short, m)))
                        .then(|| fn_return_type_by_owner.get(&(ct_short, m)))
                        .flatten();
                    let ext = || {
                        let hits = csharp_ext_methods.get(&(ct_short, m))?;
                        let mut tys = hits.iter().filter_map(|(_, owner)| {
                            let owner_short = owner.rsplit_cc().next().unwrap_or(owner);
                            fn_return_type_by_owner.get(&(owner_short, m))
                        });
                        let first = tys.next()?;
                        tys.all(|t| t == first).then_some(first)
                    };
                    // An inherited method (`LockableFileWriter.builder().setFile(f)`, from
                    // `AbstractOriginSupplier`). One that returns its receiver keeps the class.
                    if own.is_none() && matches!(src_file.language, Language::Java | Language::Kotlin) {
                        let class = chain_cls
                            .filter(|c| c.name() == ct_short)
                            .or_else(|| only_class_named(ct_short));
                        if let Some(ret) = class.and_then(|c| inherited_return(c, m)) {
                            chain_cls = class.filter(|_| ret.is_none());
                            if let Some(t) = ret {
                                cur_ty = Some((t.to_string(), src));
                            }
                            continue;
                        }
                    }
                    let owner_short = ct_short.to_string();
                    cur_ty = own.or_else(ext).map(|s| ((*s).to_string(), src));
                    // A fluent step (`Builder setX(..)` on `Tailer::Builder`) keeps its class.
                    let prev_cls = chain_cls.take();
                    if let (Some(c), Some((t, _))) = (prev_cls, &cur_ty) {
                        if c.name() == t.as_str() && owner_short == t.as_str() {
                            chain_cls = Some(c);
                        }
                    }
                    if src_file.language == Language::Java && chain_cls.is_none() {
                        if let Some((t, _)) = &cur_ty {
                            let nested = format!("{owner_short}::{t}");
                            let mut hits: Vec<&ResolverSymbol> = syms_by_name
                                .get(t.as_str())
                                .into_iter()
                                .flatten()
                                .copied()
                                .filter(|c| {
                                    is_class_like(c)
                                        && (c.qualified_name() == nested
                                            || c.qualified_name().ends_with(&format!("::{nested}")))
                                })
                                .collect();
                            let paths: Vec<&str> = hits
                                .iter()
                                .map(|s| file_by_id.get(&s.file_id).map_or("", |f| f.path.as_str()))
                                .collect();
                            prefer_caller_tree(&mut hits, &src_file.path, &paths);
                            if let [c] = hits.as_slice() {
                                chain_cls = Some(*c);
                            }
                        }
                    }
                    continue;
                }
                cur_ty = field_type_by_owner
                    .get(&(ct_short, seg))
                    .map(|s| ((*s).to_string(), src));
                chain_cls = None;
            }
            cur_ty
        } else {
            None
        };

        // PHP `parent::m()` names a class, never the type of a field called `$parent`.
        let inferred_type: Option<(String, TySource)> = if has_known_external_type
            || is_super_recv
            || !resolved.is_empty()
        {
            None
        } else {
            closure_ty
                .clone()
                .or(java_csharp_chain_type)
                .or(resolved_local_bind)
                .or_else(|| {
                    if recv_fn_call.is_some() {
                        if let Some((t, s)) =
                            recv_types.by_name(free_fn_return_types_by_name.get(recv_tail))
                        {
                            return Some((t.to_string(), s));
                        }
                    }
                    // A Rust local bound from a `match` / `if` / block value has no known
                    // type; a same-named field (`self.ignore` for `let ignore = match
                    // self.ignore {..}`) is no evidence of it.
                    if rust_untyped_local {
                        return None;
                    }
                    // A Java instance chain (`delegate.getComparator().m()`) whose steps
                    // were not typed: its last step is a call on another object, so the
                    // caller's own class is no evidence of its type.
                    let java_instance_chain = src_file.language == Language::Java
                        && recv_is_call
                        && recv_raw.contains('.')
                        && recv_raw.starts_with(|c: char| c.is_ascii_lowercase() || c == '_');
                    let tail_owner = if java_instance_chain { None } else { caller_owner_ref };
                    recv_types
                        .receiver(
                            tail_owner,
                            recv_tail,
                            recv_is_call
                                && (is_php || src_file.language == Language::Rust)
                                && recv_fn_call.is_none(),
                        )
                        // A Java call result (`BoundedInputStream.builder().m()`) typed as a
                        // library type by a same-named field of another class
                        // (`StringBuilderWriter.builder`) when repo methods carry the name.
                        .filter(|(t, s)| {
                            let short = t.split('<').next().unwrap_or(t).trim();
                            let short = short.rsplit_cc().next().unwrap_or(short);
                            let short = short.rsplit('.').next().unwrap_or(short);
                            !(recv_is_call
                                && src_file.language == Language::Java
                                && *s != TySource::Hierarchy
                                && !known_class_names.contains(short)
                                && !supertypes_by_class.contains_key(short)
                                && syms_by_name.get(recv_tail).is_some_and(|l| {
                                    l.iter().any(|m| m.kind == SymbolKind::Method)
                                }))
                        })
                        .map(|(t, s)| (t.to_string(), s))
                })
                // A generic parameter (`M multimap()`, `T value`) names no type: resolve
                // the call as if the receiver were untyped. Not in Go, which binds
                // `t *testing.T` as `T`.
                .filter(|(t, _)| {
                    let short = t.rsplit_cc().next().unwrap_or(t);
                    !(matches!(
                        src_file.language,
                        Language::Java
                            | Language::Kotlin
                            | Language::CSharp
                            | Language::Swift
                            | Language::TypeScript
                            | Language::Tsx
                    ) && short.len() <= 2
                        && short.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
                        && !known_class_names.contains(short)
                        && !supertypes_by_class.contains_key(short))
                })
                .or_else(|| {
                    let named: Option<String> = if recv_is_call {
                        None
                    } else if recv_tail
                        .chars()
                        .next()
                        .map(|c| c.is_ascii_uppercase())
                        .unwrap_or(false)
                    {
                        // Q3.5: For Java/C#, only treat a capitalized receiver as a type name
                        // if a matching type actually exists in the repo; otherwise don't guess
                        // an unrelated class name from an untyped property/enum constant.
                        if matches!(src_file.language, Language::Java | Language::CSharp) {
                            if known_class_names.contains(recv_tail)
                                || supertypes_by_class.contains_key(recv_tail)
                                // In Java only a type is written like `EnumSet`.
                                || (src_file.language == Language::Java
                                    && names_library_type(Language::Java, recv_tail, true))
                            {
                                Some(recv_tail.to_string())
                            } else {
                                None
                            }
                        } else {
                            Some(recv_tail.to_string())
                        }
                    } else if src_file.language == Language::Cpp
                        && (recv_raw.contains("::")
                            || syms_by_type_method
                                .contains_key(&(recv_tail, callee_name.as_str())))
                    {
                        Some(recv_tail.to_string())
                    } else {
                        None
                    };
                    type_from_receiver.set(named.is_some());
                    named.map(|t| (t, TySource::Hierarchy))
                })
        };

        // Go element receiver: the element type of a named slice, array or map type
        // (`type RouteList []Route`). A type with no element entry is already the
        // element's: a `[]Segment` field or local is bound as `Segment`. So is a
        // `[]labels.Labels` one (`type Labels []Label`): when the element is a repo struct
        // that can't have the method (it embeds nothing) and the bound type has it, the
        // binding already named the element. An interface or library element may have it.
        let inferred_type = if go_elem_recv {
            inferred_type.map(|(t, src)| {
                let short = t.trim_start_matches('*');
                let short = short.rsplit('.').next().unwrap_or(short);
                let has = |ty: &str| syms_by_type_method.get(&(ty, callee_name.as_str())).is_some();
                let plain_struct = |ty: &str| {
                    !supertypes_by_class.contains_key(ty)
                        && syms_by_name.get(ty).is_some_and(|v| {
                            let mut types = v.iter().filter(|s| is_class_like(s) || s.kind == SymbolKind::Interface).peekable();
                            types.peek().is_some() && types.all(|s| s.kind == SymbolKind::Struct)
                        })
                };
                match field_type_by_owner.get(&(short, "[]")) {
                    Some(e) if has(e) || !has(short) || !plain_struct(e) => ((*e).to_string(), src),
                    _ => (t, src),
                }
            })
        } else {
            inferred_type
        };
        // Java `Map.Entry<K, V> e`: a class of a library, whatever classes of that name the
        // repo has.
        let inferred_type = inferred_type.filter(|(t, src)| {
            let outer = t.rsplit_once_cc().map(|(outer, _)| outer).filter(|_| src_file.language == Language::Java);
            let library = outer.is_some_and(|o| !known_class_names.contains(o) || library_types.contains(src_file, o));
            if library {
                has_known_external_type = true;
                external_type_is_guess = *src == TySource::Guess;
                external_type_unproven = external_type_is_guess;
            }
            !library
        });
        if let Some((type_name, ty_src)) = inferred_type {
            let java_outer =
                type_name.rsplit_once_cc().map(|(o, _)| o).filter(|_| src_file.language == Language::Java);
            type_is_declared = ty_src == TySource::Hierarchy;
            let php_qualified = src_file.language == Language::Php && type_name.contains('\\');
            let ty = if php_qualified {
                type_name.rsplit('\\').next().unwrap_or(&type_name)
            } else {
                &type_name
            };
            let mut clean_type = ty
                .split('<')
                .next()
                .unwrap_or(&type_name)
                .trim_start_matches('&')
                .trim_start_lit("mut ")
                .trim()
                .rsplit_cc()
                .next()
                .unwrap_or(&type_name)
                .to_string();
            // Follow 1-hop Python generic type aliases: `Concrete = InnerModel[int]; c = Concrete(); c.model_dump()`
            if let Some(aliased) = fn_local_binds
                .and_then(|m| m.get(clean_type.as_str()).copied())
                .or_else(|| {
                    mod_local_binds
                        .and_then(|m| m.get(&clean_type))
                })
            {
                if !aliased.starts_with('@') && aliased != clean_type.as_str() {
                    clean_type = aliased.to_string();
                }
            }
            dispatch_type = Some(clean_type.clone());

            // Resolve the exact class symbol `T` in lexical scope BEFORE falling back to
            // global short-name lookup: enclosing fn -> same file -> explicit import -> star import.
            // Prevents `class Model(Base)` in `use_lazy.py` from colliding with `tc/base.py:Model`
            // or `tests/test_aliases.py:test_x::Model(BaseModel)` from colliding with `Model(RootModel)`!
            let mut lex_cls: Option<&ResolverSymbol> = chain_cls.filter(|c| {
                closure_ty.is_none() && c.name() == clean_type.as_str()
            });
            if php_qualified {
                let suffix = format!("{}.php", type_name.replace('\\', "/"));
                let mut classes = syms_by_name.get(clean_type.as_str()).into_iter()
                    .flatten().copied().filter(|c| {
                        is_class_like(c) && file_by_id.get(&c.file_id).is_some_and(|f| {
                            f.path.strip_suffix(&suffix).is_some_and(|p| p.is_empty() || p.ends_with('/'))
                        })
                    });
                if let (Some(class), None) = (classes.next(), classes.next()) {
                    lex_cls = Some(class);
                }
            }
            if let Some(outer) = java_outer.filter(|_| lex_cls.is_none()) {
                lex_cls = java_nested_class(outer, &clean_type, src_file, file_imports, &syms_by_name, &file_by_id);
            }
            if lex_cls.is_none() && caller_qname != "<module>" {
                let fn_cls_qname = format!("{}::{}", caller_qname, clean_type);
                if let Some(c) = sym_by_file_qname.get(&(*file_id, fn_cls_qname.as_str())) {
                    if is_class_like(c) {
                        lex_cls = Some(*c);
                    }
                }
            }
            if lex_cls.is_none() {
                if let Some(list) = syms_by_file_name.get(&(*file_id, clean_type.as_str())) {
                    let same_cls: Vec<&ResolverSymbol> = list
                        .iter()
                        .copied()
                        .filter(|s| is_class_like(s))
                        .collect();
                    if let Some(top) =
                        same_cls.iter().copied().find(|s| s.qualified_name() == clean_type)
                    {
                        lex_cls = Some(top);
                    } else if same_cls.len() == 1 {
                        lex_cls = Some(same_cls[0]);
                    }
                }
            }
            if lex_cls.is_none() {
                if let Some((dst_fid, orig_name)) =
                    file_imp_binds.and_then(|m| m.get(&clean_type))
                {
                    let lookup_name = orig_name.as_deref().unwrap_or(&clean_type);
                    if let Some((_rfid, rsid)) = resolve_through_barrels(
                        dst_fid,
                        lookup_name,
                        &syms_by_file_name,
                        &barrel_star,
                        &barrel_named,
                        barrel_cache,
                    ) {
                        if let Some(c) = sym_by_id.get(&rsid) {
                            if is_class_like(c) {
                                lex_cls = Some(*c);
                            }
                        }
                    }
                }
            }
            if lex_cls.is_none() {
                if let Some(stars) = star_imported_files.get(file_id) {
                    let mut hits: Vec<&ResolverSymbol> = Vec::new();
                    for &star_fid in stars {
                        if let Some((_rfid, rsid)) = resolve_through_barrels(
                            star_fid,
                            &clean_type,
                            &syms_by_file_name,
                            &barrel_star,
                            &barrel_named,
                            barrel_cache,
                        ) {
                            if let Some(c) = sym_by_id.get(&rsid) {
                                if is_class_like(c) && !hits.iter().any(|h| h.id == c.id) {
                                    hits.push(*c);
                                }
                            }
                        }
                    }
                    if hits.len() == 1 {
                        lex_cls = Some(hits[0]);
                    }
                }
            }

            // Java: a top-level class of the caller's package needs no import. The same
            // directory first, then the package in another source root
            // (`guava-tests/test/p` for `guava/src/p`). A nested class of another file is
            // not in scope by its simple name.
            if lex_cls.is_none() && src_file.language == Language::Java {
                let path_of = |s: &ResolverSymbol| {
                    file_by_id
                        .get(&s.file_id)
                        .filter(|f| f.language == Language::Java)
                        .map_or("", |f| f.path.as_str())
                };
                let top: Vec<&ResolverSymbol> = syms_by_name
                    .get(clean_type.as_str())
                    .into_iter()
                    .flatten()
                    .copied()
                    .filter(|s| {
                        is_class_like(s) && s.qualified_name() == s.name() && !path_of(s).is_empty()
                    })
                    .collect();
                let sd = parent_dir(&src_file.path);
                let mut pkg_cls: Vec<&ResolverSymbol> =
                    top.iter().copied().filter(|s| parent_dir(path_of(s)) == sd).collect();
                if pkg_cls.is_empty() {
                    let sp = java_package_dir(&src_file.path);
                    pkg_cls = top.into_iter().filter(|s| java_package_dir(path_of(s)) == sp).collect();
                    let paths: Vec<&str> = pkg_cls.iter().map(|s| path_of(s)).collect();
                    prefer_caller_tree(&mut pkg_cls, &src_file.path, &paths);
                }
                if let [cls] = pkg_cls.as_slice() {
                    lex_cls = Some(*cls);
                }
            }

            if let Some(cls) = lex_cls {
                dispatch_class_id = Some(cls.id);
                if let Some(mlist) =
                    methods_by_class_id.get(&(cls.id, callee_name.as_str()))
                {
                    let matched: Vec<&ResolverSymbol> = mlist
                        .iter()
                        .copied()
                        .filter(|dst| {
                            !closed_here(dst)
                                && (!matches!(
                                    src_file.language,
                                    Language::Java | Language::CSharp | Language::Cpp
                                ) || arg_count.map_or(true, |k| dst.matches_arity(k)))
                        })
                        .collect();
                    // Java same-arity overloads (`IOUtils.consume(in)` for `consume(InputStream)`
                    // and `consume(Reader)`): the one the arguments prove. Otherwise up to
                    // three are all linked and marked ambiguous, so coverage reads partial;
                    // more never fan out. The class's own overloads come before a
                    // superclass's; an interface's implementations go first.
                    if src_file.language == Language::Java && matched.len() > 1 {
                        has_known_external_type = true;
                        if let Some(i) = java_pick(&matched) {
                            resolved.push((matched[i], 0.94, "typed_recv_scoped"));
                        } else {
                            java_own_overloads = true;
                            if matched.len() <= 3 {
                                java_overloads = matched;
                            }
                        }
                    } else {
                        for dst in matched {
                            resolved.push((dst, 0.96, "typed_recv_scoped"));
                        }
                    }
                }
                // Allow split-file `impl Type` / Go package / C++ header+source / C# partial / Ruby / Kotlin / Swift extension methods
                if resolved.is_empty()
                    && matches!(
                        src_file.language,
                        Language::Rust
                            | Language::Go
                            | Language::CSharp
                            | Language::Cpp
                            | Language::Ruby
                            | Language::Kotlin
                            | Language::Swift
                    )
                {
                    if let Some(list) =
                        syms_by_type_method.get(&(clean_type.as_str(), callee_name.as_str()))
                    {
                        let cls_path = file_by_id
                            .get(&cls.file_id)
                            .map(|f| f.path.as_str())
                            .unwrap_or("");
                        let same_scope: Vec<&&ResolverSymbol> = list
                            .iter()
                            .filter(|s| {
                                let sp = file_by_id
                                    .get(&s.file_id)
                                    .map(|f| f.path.as_str())
                                    .unwrap_or("");
                                extension_visible(s.file_id)
                                    && arg_count.map_or(true, |k| s.matches_arity(k))
                                    && (s.file_id == cls.file_id
                                        || (src_file.language == Language::Rust
                                            && rust_ws.crate_prefix_of(sp)
                                                == rust_ws.crate_prefix_of(cls_path))
                                        // A local trait implemented for a foreign type
                                        // (`impl PackageIdSpecQuery for PackageIdSpec`
                                        // in the caller's crate).
                                        || (src_file.language == Language::Rust
                                            && rust_ws.same_target_or_lib(sp, &src_file.path))
                                        || (src_file.language == Language::Go
                                            && parent_dir(sp) == parent_dir(cls_path))
                                        || (matches!(
                                            src_file.language,
                                            Language::Cpp
                                                | Language::CSharp
                                                | Language::Ruby
                                                | Language::Kotlin
                                                | Language::Swift
                                        ) && file_by_id
                                            .get(&s.file_id)
                                            .is_some_and(|f| {
                                                languages_compatible(
                                                    src_file.language,
                                                    f.language,
                                                )
                                            })))
                            })
                            .collect();
                        if !same_scope.is_empty() && same_scope.len() <= 3 {
                            for dst in same_scope {
                                resolved.push((*dst, 0.94, "typed_recv_scoped"));
                            }
                        }
                    }
                }
                // Walk ONLY this exact class's resolved base `sym_id`s (never another file's `Model`!)
                if resolved.is_empty() && !java_own_overloads {
                    for dst in resolve_method_in_base_ids(cls.id, callee_name) {
                        resolved.push((dst, 0.92, "typed_recv_inherited"));
                    }
                }
                // For TypeScript/JS interfaces (`private readonly routesResolver: Resolver`),
                // interfaces don't have concrete `method_definition` bodies: dispatch to
                // implementing classes (`RoutesResolver implements Resolver`) via `resolved_subs_by_sym_id`!
                // Not for a Java static method (`IOIterator.adapt(it)`): no implementation
                // inherits it.
                let java_static = !java_overloads.is_empty() && java_overloads.iter().all(|m| m.is_static());
                if resolved.is_empty() && cls.kind == SymbolKind::Interface && !java_static {
                    let mut visited_ids: HashSet<i64> = HashSet::new();
                    let mut id_q: std::collections::VecDeque<(i64, usize)> =
                        std::collections::VecDeque::new();
                    visited_ids.insert(cls.id);
                    id_q.push_back((cls.id, 0));
                    let mut impl_hits: Vec<&ResolverSymbol> = Vec::new();
                    while let Some((cur_id, depth)) = id_q.pop_front() {
                        if depth >= 4 {
                            continue;
                        }
                        if let Some(subs) = resolved_subs_by_sym_id.get(&cur_id) {
                            for &sub_id in subs {
                                if !visited_ids.insert(sub_id) {
                                    continue;
                                }
                                if let Some(mlist) =
                                    methods_by_class_id.get(&(sub_id, callee_name.as_str()))
                                {
                                    for dst in mlist {
                                        if Some(dst.id) == src_sym_id {
                                            continue;
                                        }
                                        let dst_ok = file_by_id
                                            .get(&dst.file_id)
                                            .map(|df| {
                                                languages_compatible(
                                                    src_file.language,
                                                    df.language,
                                                ) && (src_is_test
                                                    || (!dst.is_test && !df.is_test))
                                            })
                                            .unwrap_or(false);
                                        if dst_ok
                                            && !impl_hits.iter().any(|h| h.id == dst.id)
                                        {
                                            impl_hits.push(*dst);
                                        }
                                    }
                                }
                                id_q.push_back((sub_id, depth + 1));
                            }
                        }
                    }
                    if !impl_hits.is_empty() && impl_hits.len() <= 6 {
                        for dst in impl_hits {
                            resolved.push((dst, 0.86, "interface_impl_method"));
                        }
                    }
                }
                // Rust: a method the type does not declare itself is a default method of a
                // trait, and the language only allows the call when that trait is in scope:
                // imported by name, or declared in this file or a glob-imported one.
                if resolved.is_empty() && src_file.language == Language::Rust {
                    let is_trait_method = |m: &ResolverSymbol| {
                        m.qualified_name().rsplit_once_cc().is_some_and(|(owner, _)| {
                            sym_by_file_qname
                                .get(&(m.file_id, owner))
                                .is_some_and(|o| o.kind == SymbolKind::Trait)
                        }) && arg_count.map_or(true, |k| m.matches_arity(k))
                    };
                    let mut in_scope: Vec<&ResolverSymbol> = Vec::new();
                    for fid in std::iter::once(file_id)
                        .chain(star_imported_files.get(file_id).into_iter().flatten())
                    {
                        for m in syms_by_file_name
                            .get(&(*fid, callee_name.as_str()))
                            .into_iter()
                            .flatten()
                        {
                            if is_trait_method(m) {
                                in_scope.push(*m);
                            }
                        }
                    }
                    for (dst_fid, trait_name) in
                        file_imp_binds.into_iter().flat_map(|m| m.targets())
                    {
                        let Some(list) =
                            syms_by_type_method.get(&(trait_name, callee_name.as_str()))
                        else {
                            continue;
                        };
                        if !list.iter().any(|m| is_trait_method(m)) {
                            continue;
                        }
                        let Some((trait_fid, _)) = resolve_through_barrels(
                            dst_fid,
                            trait_name,
                            &syms_by_file_name,
                            &barrel_star,
                            &barrel_named,
                            barrel_cache,
                        ) else {
                            continue;
                        };
                        in_scope.extend(
                            list.iter()
                                .copied()
                                .filter(|m| m.file_id == trait_fid && is_trait_method(m)),
                        );
                    }
                    in_scope.sort_by_key(|m| m.id);
                    in_scope.dedup_by_key(|m| m.id);
                    if let [only] = in_scope.as_slice() {
                        resolved.push((*only, 0.92, "typed_recv_inherited"));
                    }
                }
                // Since `clean_type` resolved to a concrete local/imported class `cls` that
                // does NOT have `callee_name`, block Priority 2d/5 from guessing an unrelated method!
                // A guessed type may be the wrong class, so it never blocks them.
                if resolved.is_empty() && ty_src != TySource::Guess {
                    has_known_external_type = true;
                }
            } else {
                if let Some(list) =
                    syms_by_type_method.get(&(clean_type.as_str(), callee_name.as_str()))
                {
                    // Prefer methods in imported files or same file; for Java same-package
                    // siblings (no explicit import), link only when the method name is
                    // unambiguous (not overloaded) so calls like `IOUtils.copy(...)` are
                    // never fanned out across every overload.
                    let scoped: Vec<&&ResolverSymbol> = list
                        .iter()
                        .filter(|s| {
                            s.file_id == *file_id
                                || file_imports
                                    .map(|imps| imps.contains(&s.file_id))
                                    .unwrap_or(false)
                        })
                        .collect();
                    // Java siblings of the caller's package (no import needed). The package
                    // is read from the source layout, so `src/test/java/p` and
                    // `src/main/java/p` are one package.
                    let mut java_same_pkg: Vec<&ResolverSymbol> =
                        if scoped.is_empty() && src_file.language == Language::Java {
                            let sp = java_package_dir(&src_file.path);
                            list.iter()
                                .copied()
                                .filter(|s| {
                                    arg_count.map_or(true, |k| s.matches_arity(k))
                                        && file_by_id.get(&s.file_id).is_some_and(|f| {
                                            f.language == Language::Java
                                                && java_package_dir(&f.path) == sp
                                        })
                                })
                                .collect()
                        } else {
                            Vec::new()
                        };
                    let pkg_paths: Vec<&str> = java_same_pkg
                        .iter()
                        .map(|s| file_by_id.get(&s.file_id).map_or("", |f| f.path.as_str()))
                        .collect();
                    prefer_caller_tree(&mut java_same_pkg, &src_file.path, &pkg_paths);
                    if !scoped.is_empty() {
                        for dst in scoped {
                            resolved.push((*dst, 0.96, "typed_recv_scoped"));
                        }
                    } else if java_same_pkg.len() == 1 {
                        resolved.push((java_same_pkg[0], 0.96, "typed_recv_scoped"));
                    } else {
                        // Prefer exported (`pub`) production definitions over crate-internal helpers
                        // when multiple same-name types exist across modules (e.g. `runtime::Handle::current`
                        // vs internal `scheduler::Handle::current` / `time::Handle::current`).
                        let prod_list: Vec<&&ResolverSymbol> = list
                            .iter()
                            .filter(|s| {
                                !s.is_test
                                    && file_by_id
                                        .get(&s.file_id)
                                        .map(|f| {
                                            !f.is_test
                                                && languages_compatible(
                                                    src_file.language,
                                                    f.language,
                                                )
                                                && (src_file.language != Language::Rust
                                                    || rust_ws.can_reach(
                                                        &src_file.path,
                                                        &f.path,
                                                        src_is_test,
                                                    ))
                                        })
                                        .unwrap_or(false)
                            })
                            .collect();
                        // Java: only the overloads that fit the arity, and of two copies of
                        // one source tree the one under the caller's root.
                        let java = src_file.language == Language::Java;
                        let narrow = |v: &mut Vec<&&ResolverSymbol>| {
                            if !java {
                                return;
                            }
                            if v.iter().any(|s| arg_count.map_or(true, |k| s.matches_arity(k))) {
                                v.retain(|s| arg_count.map_or(true, |k| s.matches_arity(k)));
                            }
                            let paths: Vec<&str> = v
                                .iter()
                                .map(|s| file_by_id.get(&s.file_id).map_or("", |f| f.path.as_str()))
                                .collect();
                            prefer_caller_tree(v, &src_file.path, &paths);
                        };
                        let mut prod_list = prod_list;
                        narrow(&mut prod_list);
                        let exported_prod: Vec<&&ResolverSymbol> = prod_list
                            .iter()
                            .copied()
                            .filter(|s| s.exported)
                            .collect();
                        let chosen: &[&&ResolverSymbol] =
                            if !exported_prod.is_empty() && exported_prod.len() <= 3 {
                                &exported_prod
                            } else if !prod_list.is_empty() {
                                &prod_list
                            } else {
                                &[]
                            };
                        let mut all_list: Vec<&&ResolverSymbol> = list
                            .iter()
                            .filter(|s| {
                                file_by_id.get(&s.file_id).is_some_and(|f| {
                                    languages_compatible(src_file.language, f.language)
                                })
                            })
                            .collect();
                        narrow(&mut all_list);
                        if !chosen.is_empty() && chosen.len() <= 3 {
                            for dst in chosen {
                                resolved.push((**dst, 0.88, "typed_recv_global"));
                            }
                        } else if all_list.len() <= 3 && src_file.language != Language::Rust {
                            for dst in all_list {
                                resolved.push((*dst, 0.88, "typed_recv_global"));
                            }
                        }
                    }
                }
                // Also traverse embedded structs / superclasses (`s.BaseMethod()`, `child.inherited()`)
                if resolved.is_empty() {
                    for dst in resolve_in_ancestors(
                        &clean_type,
                        callee_name,
                        *file_id,
                        file_imports,
                        &supertypes_by_class,
                        &class_bases,
                        &syms_by_type_method,
                        &file_by_id,
                    ) {
                        resolved.push((dst, 0.92, "typed_recv_inherited"));
                    }
                }
            }
            // Q3.4: C# extension methods (`static R M(this TargetType x, ...)`) on `clean_type`
            // or any of its base classes / implemented interfaces.
            if resolved.is_empty()
                && src_file.language == Language::CSharp
                && !csharp_ext_methods.is_empty()
            {
                let mut ext_targets: Vec<&str> = vec![clean_type.as_str()];
                if let Some(cls) = lex_cls {
                    let mut seen_ids: HashSet<i64> = HashSet::new();
                    let mut q: std::collections::VecDeque<(i64, usize)> =
                        std::collections::VecDeque::new();
                    seen_ids.insert(cls.id);
                    q.push_back((cls.id, 0));
                    while let Some((cid, d)) = q.pop_front() {
                        if d >= 4 {
                            continue;
                        }
                        if let Some(bases) = resolved_bases_by_sym_id.get(&cid) {
                            for &bid in bases {
                                if seen_ids.insert(bid) {
                                    if let Some(bs) = sym_by_id.get(&bid) {
                                        if !ext_targets.contains(&bs.name()) {
                                            ext_targets.push(bs.name());
                                        }
                                    }
                                    q.push_back((bid, d + 1));
                                }
                            }
                        }
                    }
                }
                if let Some(sups) = supertypes_by_class.get(clean_type.as_str()) {
                    for sup in sups {
                        if !ext_targets.contains(sup) {
                            ext_targets.push(*sup);
                        }
                    }
                }
                for target_ty in ext_targets {
                    if let Some(hits) =
                        csharp_ext_methods.get(&(target_ty, callee_name.as_str()))
                    {
                        for &(ext_fid, ext_owner) in hits {
                            if let Some(list) =
                                syms_by_file_name.get(&(ext_fid, callee_name.as_str()))
                            {
                                for dst in list {
                                    let owner_ok = ext_owner.is_empty()
                                        || dst.qualified_name().rsplit_once_cc().is_some_and(
                                            |(o, _)| {
                                                o == ext_owner
                                                    || o.rsplit_cc().next()
                                                        == Some(ext_owner)
                                            },
                                        );
                                    if owner_ok
                                        && arg_count.map_or(true, |k| {
                                            dst.matches_arity(k.saturating_add(1))
                                        })
                                        && !resolved.iter().any(|(r, _, _)| r.id == dst.id)
                                    {
                                        resolved.push((*dst, 0.90, "csharp_ext_method"));
                                        has_known_external_type = false;
                                    }
                                }
                            }
                        }
                    }
                    if !resolved.is_empty() {
                        break;
                    }
                }
            }
            // Kotlin: an extension function is in scope only in its package or through an
            // import. One reached through the receiver's type from elsewhere is another
            // package's same-named extension (`HttpMessage.contentLength()` in a file that
            // imports only `ApplicationRequest.contentLength()`).
            // A guessed receiver type that only reached such extensions was a wrong guess.
            if src_file.language == Language::Kotlin && !resolved.is_empty() {
                resolved.retain(|(d, _, _)| {
                    !d.is_kt_ext()
                        || extension_visible(d.file_id)
                        || kotlin_fn_visible(d.file_id, callee_name.as_str())
                });
                if resolved.is_empty() {
                    has_known_external_type = false;
                    if ty_src == TySource::Guess {
                        dispatch_type = None;
                    }
                }
            }
            // If the receiver has a known UpperCamelCase type that does NOT exist in this repo
            // (e.g. `self._pool = httpcore.ConnectionPool(...)`, `Generator`, `Vec`, `Context`),
            // never fall through to untyped Priority 2d or Priority 5 and match an unrelated repo method!
            // A guessed external type blocks them too, except in PHP, where a closure
            // parameter or chain typed by name only is often the wrong class.
            if resolved.is_empty()
                && (ty_src != TySource::Guess || src_file.language != Language::Php)
                && clean_type
                    .chars()
                    .next()
                    .map(|c| c.is_ascii_uppercase())
                    .unwrap_or(false)
                && !syms_by_name.contains_key(clean_type.as_str())
                && !supertypes_by_class.contains_key(clean_type.as_str())
            {
                // Rust, Java and Kotlin only: in Swift a local of a library type (`let
                // container = try decoder.container(...)`) and in JS a DOM object
                // (`dispatchEvent`) share method names with repo types.
                external_type_is_guess = !has_known_external_type
                    && ty_src == TySource::Guess
                    && matches!(
                        src_file.language,
                        Language::Rust | Language::Java | Language::Kotlin
                    );
                external_type_unproven = !has_known_external_type
                    && (ty_src == TySource::Guess
                        || !names_library_type(src_file.language, &clean_type, type_from_receiver.get()));
                has_known_external_type = true;
            }
            // Java, Kotlin, PHP: the receiver's type is a library's (`Entry` of `java.util.Map`,
            // not the repo's `Multiset.Entry`), so no repo class of that name has the method.
            // Kotlin extension functions still reach it. A receiver written with its package
            // (`com.google.common.base.Optional.of(..)`) does not go through the import.
            let with_package = recv.strip_suffix(clean_type.as_str()).is_some_and(|p| {
                p.ends_with('.') && p.starts_with(|c: char| c.is_ascii_lowercase())
            });
            if ty_src != TySource::Guess
                && !php_qualified
                && !with_package
                && java_outer.is_none()
                && library_types.contains(src_file, &clean_type)
            {
                resolved.retain(|(d, _, _)| d.is_kt_ext());
                java_overloads.clear();
                if resolved.is_empty() {
                    has_known_external_type = true;
                    external_type_is_guess = false;
                    external_type_unproven = false;
                    dispatch_class_id = None;
                }
            }
            // TS/JS: the receiver's type is imported from an external package
            // (`import { Worker } from 'node:worker_threads'; new Worker(..).on(..)`), even if the
            // repo has its own symbols of that name.
            if resolved.is_empty()
                && matches!(
                    src_file.language,
                    Language::TypeScript | Language::Tsx | Language::JavaScript
                )
                && ts_external_bindings
                    .get(file_id)
                    .is_some_and(|s| s.contains(clean_type.as_str()))
                && file_imp_binds.and_then(|m| m.get(clean_type.as_str())).is_none()
            {
                has_known_external_type = true;
                external_type_is_guess = false;
                external_type_unproven = outside(&[clean_type.as_str()]) != CallResult::Outside;
            }
        }
    }
    if resolved.is_empty() && !java_overloads.is_empty() {
        for dst in java_overloads.drain(..) {
            resolved.push((dst, 0.80, "overload_ambiguous"));
        }
    }
    // Swift: a call on a library type (`[1, 2].uniquing()`, `String(x).snakeCased()`)
    // reaches a method the repo adds in an extension of a library type or protocol
    // (`extension Sequence`). Link it when exactly one such method fits the labels.
    if resolved.is_empty()
        && src_file.language == Language::Swift
        && recv_tail != "Self"
        && recv_tail.starts_with(|c: char| c.is_ascii_uppercase())
        && recv_tail.chars().all(|c| c.is_alphanumeric() || c == '_')
    {
        let declares_type = |name: &str| {
            syms_by_name.get(name).is_some_and(|v| {
                v.iter().any(|s| {
                    matches!(
                        s.kind,
                        SymbolKind::Class
                            | SymbolKind::Struct
                            | SymbolKind::Enum
                            | SymbolKind::Interface
                            | SymbolKind::TypeAlias
                    )
                })
            })
        };
        if !declares_type(recv_tail) {
            let mut hits: Vec<(&ResolverSymbol, f64, &'static str)> = syms_by_name
                .get(callee_name.as_str())
                .into_iter()
                .flatten()
                .copied()
                .filter(|d| {
                    d.kind == SymbolKind::Method
                        && Some(d.id) != src_sym_id
                        && file_by_id.get(&d.file_id).is_some_and(|f| f.language == Language::Swift)
                        && d.qualified_name().rsplit_once_cc().is_some_and(|(o, _)| {
                            let o = o.rsplit_cc().next().unwrap_or(o);
                            !declares_type(o) && swift_stdlib_conforms(recv_tail, o)
                        })
                })
                .map(|d| (d, 0.7, "swift_libtype_ext"))
                .collect();
            if let Some(call) = call_labels {
                swift_pick_overloads(&mut hits, call, &swift_sigs, &swift_targets);
            }
            if hits.len() == 1 {
                resolved.push(hits[0]);
            }
        }
    }

    // 2d: Receiver is unknown:
    //   (i) First check same-file methods (`zones.when(...)` inside `ics.rs` where `Zones::when`
    //       is defined in the same file — never creates cross-file cycles!).
    //   (ii) Then check imported files for matching methods.
    // NEVER run 2d for:
    //   - `self.`/`this.`/`super.` calls
    //   - explicit UpperCamelCase type receivers (`Box::new`, `Vec::new`, `Map::new`):
    //     if 2b/2c didn't find `Type::method`, it is an external type (stdlib/third-party),
    //     NEVER an unrelated `Workspace::new` or `DocumentEditor::new`!
    //   - generic constructor/stdlib/trait names (`new`, `default`, `from`, `into`, `clone`, etc.)
    //   - Rust dot-calls (`cx.new(...)`) targeting associated functions without a `self` receiver!
    let recv_tail_is_type = recv_tail
        .chars()
        .next()
        .map(|c| c.is_ascii_uppercase())
        .unwrap_or(false);
    let is_generic_ctor_or_stdlib = matches!(
        callee_name.as_str(),
        "new"
            | "default"
            | "from"
            | "into"
            | "try_from"
            | "try_into"
            | "clone"
            | "fmt"
            | "drop"
            | "eq"
            | "ne"
            | "cmp"
            | "partial_cmp"
            | "hash"
            | "deref"
            | "deref_mut"
            | "as_ref"
            | "as_mut"
            | "borrow"
            | "borrow_mut"
            | "next"
            | "poll"
    ) || ignored_calls.contains(callee_name.as_str());
    let is_rust_dot_call = src_file.language == Language::Rust && !recv_raw.contains("::");
    if resolved.is_empty()
        && !is_super_recv
        && !is_self_recv_call
        && !recv_tail_is_type
        && !has_known_external_type
        && (!is_generic_ctor_or_stdlib
            || (src_file.language == Language::JavaScript && callee_name.as_str() == "clone"))
    {
        if let Some(list) = syms_by_file_name.get(&(*file_id, callee_name.as_str())) {
            let same_file_methods: Vec<&ResolverSymbol> = list
                .iter()
                .copied()
                .filter(|dst| {
                    Some(dst.id) != src_sym_id
                        && (dst.kind == SymbolKind::Method
                            // PHP `$x->f()` / `X::f()` never calls a plain function.
                            || (!matches!(src_file.language, Language::Rust | Language::Php)
                                && dst.kind == SymbolKind::Function))
                        && (!is_rust_dot_call || dst.has_rust_self_param())
                })
                .collect();
            if same_file_methods.len() == 1 {
                resolved.push((same_file_methods[0], 0.85, "same_file_method"));
            }
        }
        if resolved.is_empty() {
            if let Some(list) = escaping_by_file_name.get(&(*file_id, callee_name.as_str()))
            {
                let esc_hits: Vec<&ResolverSymbol> = list
                    .iter()
                    .copied()
                    .filter(|dst| Some(dst.id) != src_sym_id)
                    .collect();
                if esc_hits.len() == 1 {
                    resolved.push((esc_hits[0], 0.85, "same_file_method"));
                }
            }
        }
    }
    if resolved.is_empty()
        && !is_super_recv
        && !is_self_recv_call
        && !recv_tail_is_type
        && !has_known_external_type
        && !is_generic_ctor_or_stdlib
    {
        if let Some(imps) = imports_by_path() {
            let mut imp_hits: Vec<&ResolverSymbol> = Vec::new();
            for dst_fid in imps {
                let dst_ok = file_by_id
                    .get(dst_fid)
                    .map(|df| {
                        languages_compatible(src_file.language, df.language)
                            && (src_file.language != Language::Rust
                                || rust_ws.can_reach(&src_file.path, &df.path, src_is_test))
                    })
                    .unwrap_or(false);
                if !dst_ok {
                    continue;
                }
                if let Some(list) = syms_by_file_name.get(&(*dst_fid, callee_name.as_str()))
                {
                    let same_crate = src_file.language == Language::Rust
                        && rust_ws.crate_prefix_of(&src_file.path)
                            == file_by_id
                                .get(dst_fid)
                                .and_then(|df| rust_ws.crate_prefix_of(&df.path));
                    for dst in list {
                        // In Rust, a dot-method call `x.foo()` cannot invoke a bare free function,
                        // an associated function without `self` (`Workspace::new`), or a private
                        // method defined in another crate!
                        if is_rust_dot_call {
                            if dst.kind == SymbolKind::Function
                                || !dst.has_rust_self_param()
                            {
                                continue;
                            }
                            if !dst.exported && !same_crate {
                                continue;
                            }
                        }
                        if dst.file_private && dst.file_id != *file_id {
                            continue;
                        }
                        imp_hits.push(*dst);
                    }
                }
            }
            if imp_hits.is_empty() {
                for dst_fid in imps {
                    if let Some(list) =
                        escaping_by_file_name.get(&(*dst_fid, callee_name.as_str()))
                    {
                        for dst in list {
                            imp_hits.push(*dst);
                        }
                    }
                }
            }
            if let Some(root) = recv_member_root.as_deref() {
                let owned_by_root = imp_hits.iter().any(|d| {
                    d.qualified_name()
                        .rsplit_once_cc()
                        .is_some_and(|(owner, _)| owner.rsplit_cc().next() == Some(root))
                });
                if owned_by_root {
                    imp_hits.clear();
                }
            }
            // PHP: `$builder->select()` with `select` in several imported files: keep the
            // class this file imports under the variable's name (`use ...\Query\Builder;`
            // rather than `use ...\Eloquent\Builder as EloquentBuilder;`).
            if src_file.language == Language::Php && imp_hits.len() > 1 {
                let mut chars = recv_tail.chars();
                let class_name: Option<String> = chars
                    .next()
                    .map(|c| c.to_ascii_uppercase().to_string() + chars.as_str());
                let named_fid = class_name
                    .as_deref()
                    .and_then(|n| file_imp_binds.and_then(|b| b.get(n)))
                    .map(|(fid, _)| fid);
                if let Some(fid) = named_fid {
                    if imp_hits.iter().any(|d| d.file_id == fid) {
                        imp_hits.retain(|d| d.file_id == fid);
                    }
                }
            }
            if imp_hits.len() == 1 {
                // Unknown-receiver heuristic dot-call: keep below `cycles` 0.80 confidence gate
                resolved.push((imp_hits[0], 0.72, "imported_file_method"));
            } else if imp_hits.len() == 2 {
                for dst in imp_hits {
                    resolved.push((dst, 0.65, "imported_file_method_multi"));
                }
            }
        }
    }
    // C# extension method on a receiver of unknown type (`User.GetUserId()`, a property of
    // a framework base class): the extension methods of that name whose parameters fit the
    // call (the `this` parameter counts), when at most three do.
    // A receiver of a known non-repo type (`string key`) takes only extensions of that
    // type, of `object` or of a type parameter (`this T value`).
    let cs_recv_is_repo_type = !recv.contains('.')
        && !recv.contains('(')
        && known_class_names.contains(recv);
    // A repo type named like the receiver (`User.GetUserId()` next to a `User` entity)
    // that has no such member is not the receiver: C# would reject the call.
    let cs_recv_ty_hint = dispatch_type
        .as_deref()
        .or_else(|| cs_recv_is_repo_type.then_some(recv));
    // An instance method that takes other arguments does not hide an extension method
    // (`item.HasImage(type)` next to `BaseItem.HasImage(type, index)`).
    let cs_arity_miss = src_file.language == Language::CSharp
        && !resolved.is_empty()
        && arg_count.is_some_and(|k| {
            resolved.iter().all(|(d, _, why)| {
                !d.matches_arity(if *why == "csharp_ext_method" { k.saturating_add(1) } else { k })
            })
        });
    if cs_arity_miss {
        resolved.clear();
    }
    if resolved.is_empty()
        && src_file.language == Language::CSharp
        && !is_super_recv
        && cs_recv_ty_hint.is_none_or(|t| {
            !known_class_names.contains(t)
                || cs_arity_miss
                || syms_by_type_method.get(&(t, callee_name.as_str())).is_none()
        })
    {
        // The hint type and its supertypes, which its extensions may extend.
        let mut cs_hint_types: Vec<&str> = Vec::new();
        if let Some(t) = cs_recv_ty_hint {
            cs_hint_types.push(t);
            let mut i = 0;
            while i < cs_hint_types.len() && cs_hint_types.len() < 32 {
                if let Some(sups) = supertypes_by_class.get(cs_hint_types[i]) {
                    for sup in sups {
                        let sup = sup.split('<').next().unwrap_or(sup).trim();
                        if !cs_hint_types.contains(&sup) {
                            cs_hint_types.push(sup);
                        }
                    }
                }
                i += 1;
            }
        }
        if let Some(exts) = csharp_ext_by_name.get(callee_name.as_str()) {
            let mut hits: Vec<&ResolverSymbol> = Vec::new();
            for &(ext_fid, ext_owner, ext_ty) in exts {
                // A typed receiver takes extensions of its type, `object` or a type
                // parameter; a repo type (often guessed from a property name) also takes
                // extensions of a non-repo type, which its typed tier never tried.
                if let Some(t) = cs_recv_ty_hint {
                    let generic = ext_ty.len() <= 2 && ext_ty.starts_with('T')
                        || ext_ty.len() > 1 && ext_ty.starts_with('T') && ext_ty[1..].starts_with(|c: char| c.is_ascii_uppercase());
                    let foreign = known_class_names.contains(t) && !known_class_names.contains(ext_ty);
                    let inherited = cs_hint_types.contains(&ext_ty);
                    if !(ext_ty.eq_ignore_ascii_case(t) || ext_ty == "object" || generic || foreign || inherited) {
                        continue;
                    }
                }
                let Some(list) = syms_by_file_name.get(&(ext_fid, callee_name.as_str())) else {
                    continue;
                };
                for dst in list {
                    let owner_ok = ext_owner.is_empty()
                        || dst.qualified_name().rsplit_once_cc().is_some_and(|(o, _)| {
                            o == ext_owner || o.rsplit_cc().next() == Some(ext_owner)
                        });
                    if owner_ok
                        && arg_count.is_none_or(|k| dst.matches_arity(k.saturating_add(1)))
                        && !hits.iter().any(|h| h.id == dst.id)
                    {
                        hits.push(*dst);
                    }
                }
            }
            if hits.len() > 1 && !src_is_test {
                hits.retain(|d| !d.is_test && !file_by_id.get(&d.file_id).is_some_and(|f| f.is_test));
            }
            if hits.len() == 1 {
                resolved.push((hits[0], 0.75, "csharp_ext_untyped"));
            } else if hits.len() <= 3 {
                for dst in hits {
                    resolved.push((dst, 0.65, "csharp_ext_untyped"));
                }
            }
        }
    }
} else {
    // Unqualified call `callee_name(...)`
    // 0: Skip Rust unqualified calls explicitly imported from stdlib/external crates
    // (e.g. `use std::fs::remove_file; remove_file(p);`) unless defined in the same file
    if src_file.language == Language::Rust
        && rust_external_bindings
            .get(file_id)
            .map(|s| s.contains(callee_name.as_str()))
            .unwrap_or(false)
        && !syms_by_file_name.contains_key(&(*file_id, callee_name.as_str()))
    {
        results.set(CallResult::Outside);
        continue;
    }
    if src_file.language == Language::Python
        && py_external_bindings
            .get(file_id)
            .map(|s| s.contains(callee_name.as_str()))
            .unwrap_or(false)
        && file_imp_binds.and_then(|m| m.get(callee_name.as_str())).is_none()
        && !syms_by_file_name.contains_key(&(*file_id, callee_name.as_str()))
        && lookup_local_bind(callee_name).is_none()
    {
        results.set(outside(&[callee_name.as_str()]));
        continue;
    }
    // Destructured local: `(key, from_value)` for `@destr:<key>` (true) / `@param:<key>` (false).
    // Only the property key is ever looked up, never the local name.
    // (key, value-destructured, function the value came from, array element)
    let mut destr_key: Option<(String, bool, Option<String>, bool)> = None;
    // C# local function of the caller's method (or an enclosing one): it shadows every
    // member of that name.
    if src_file.language == Language::CSharp {
        if let Some(target_q) = lookup_local_bind(callee_name).and_then(|t| t.strip_prefix("@fn:")) {
            if let Some(dst) = sym_by_file_qname.get(&(*file_id, target_q)) {
                if Some(dst.id) != src_sym_id {
                    resolved.push((*dst, 0.96, "local_fn"));
                }
            }
        }
    }
    // 0b: In TS/TSX/JS, skip bare calls to external package imports or local parameters/variables
    // (e.g. `new Promise((resolve) => { resolve(1); })`, `<ExternalDialog />`)
    if matches!(
        src_file.language,
        Language::TypeScript | Language::Tsx | Language::JavaScript
    ) {
        if ts_external_bindings
            .get(file_id)
            .map(|s| s.contains(callee_name.as_str()))
            .unwrap_or(false)
            && file_imp_binds.and_then(|m| m.get(callee_name.as_str())).is_none()
            && !syms_by_file_name.contains_key(&(*file_id, callee_name.as_str()))
            && lookup_local_bind(callee_name).is_none()
        {
            results.set(outside(&[callee_name.as_str()]));
            continue;
        }
        if let Some(local_tag) = lookup_local_bind(callee_name) {
            if let Some(target_q) = local_tag.strip_prefix("@fn:") {
                if let Some(dst) = sym_by_file_qname.get(&(*file_id, target_q)) {
                    if Some(dst.id) != src_sym_id {
                        resolved.push((*dst, 0.96, "local_fn"));
                    } else {
                        results.set(CallResult::Linked);
                        continue;
                    }
                } else {
                    results.set(CallResult::LocalValue);
                    continue;
                }
            } else if local_tag == "@local"
                || local_tag == crate::parser::TS_PATTERN_LOCAL_TAG
                || local_tag.starts_with("@obj")
            {
                results.set(CallResult::LocalValue);
                continue;
            } else if let Some(key) = local_tag.strip_prefix("@destr:") {
                let (key, hint) = split_destr_tag(key);
                let (key, array) = match key.strip_prefix(crate::parser::TS_ARRAY_ELEM_MARK) {
                    Some(elem) => (elem, true),
                    None => (key, false),
                };
                destr_key = Some((key.to_string(), true, hint.map(str::to_string), array));
            } else if let Some(key) = local_tag.strip_prefix("@param:") {
                destr_key = Some((key.to_string(), false, None, false));
            } else if matches!(local_tag, "any" | "unknown")
                && is_fn_scope_bound(callee_name)
            {
                // Function-local value annotated `any` / `unknown` (`(handler: any) => handler()`):
                // a parameter or variable of unknown type, never a declaration found by name.
                results.set(CallResult::LocalValue);
                continue;
            }
        }
    }
    // Java: the calling class or one around it has a method of this name, its own or
    // inherited. An anonymous class (`java_anon`) has those of its supertype as well.
    let java_member_in_scope = || {
        let has = |id: i64| {
            methods_by_class_id.get(&(id, callee_name.as_str())).is_some_and(|l| !l.is_empty())
                || !resolve_method_in_base_ids(id, callee_name).is_empty()
        };
        let mut scope = owner_caller;
        while let Some((owner, _)) = scope.rsplit_once_cc() {
            if sym_by_file_qname.get(&(*file_id, owner)).is_some_and(|c| has(c.id)) {
                return true;
            }
            scope = owner;
        }
        java_anon.is_some_and(|ty| {
            syms_by_name.get(ty).into_iter().flatten().any(|c| {
                matches!(c.kind, SymbolKind::Class | SymbolKind::Interface)
                    && file_by_id.get(&c.file_id).is_some_and(|f| f.language == Language::Java)
                    && has(c.id)
            })
        })
    };
    // 1a: Explicit imported symbol binding (a renamed destructured local never names an import;
    // `const { t } = useI18n()` next to `import { t }` keeps today's import link; an array
    // element is positional and never names an import)
    if resolved.is_empty()
        && destr_key
            .as_ref()
            .is_none_or(|(k, _, _, array)| !*array && k.as_str() == callee_name.as_str())
    {
        // Java: `import static a.b.C.m;` brings the methods `m` of class `C`, its own or
        // inherited, unless the calling class or one around it has an `m` too.
        if src_file.language == Language::Java {
            for dst_fid in file_imp_binds.into_iter().flat_map(|b| b.files(callee_name.as_str())) {
                let class = file_by_id.get(&dst_fid).and_then(|f| {
                    let stem = Path::new(&f.path).file_stem()?.to_str()?;
                    sym_by_file_qname.get(&(dst_fid, stem)).copied()
                });
                let mut found: Vec<&ResolverSymbol> = Vec::new();
                if let Some(class) = class.filter(|_| !java_member_in_scope()) {
                    found.extend(methods_by_class_id.get(&(class.id, callee_name.as_str())).into_iter().flatten());
                    if found.is_empty() {
                        found = resolve_method_in_base_ids(class.id, callee_name);
                    }
                }
                found.retain(|m| arg_count.is_none_or(|k| m.matches_arity(k)));
                resolved.extend(found.into_iter().map(|m| (m, 1.0, "imported_symbol")));
            }
        } else if let Some(binds) = file_imp_binds {
            if let Some((dst_fid, orig_name)) = binds.get(callee_name.as_str()) {
                let target_name = orig_name.as_deref().unwrap_or(callee_name);
                if let Some(list) =
                    syms_by_file_name.get(&(dst_fid, target_name))
                {
                    for dst in list {
                        if matches!(
                            src_file.language,
                            Language::Rust
                                | Language::Python
                                | Language::TypeScript
                                | Language::Tsx
                                | Language::JavaScript
                        ) && dst.kind == SymbolKind::Method
                        {
                            continue;
                        }
                        if matches!(
                            src_file.language,
                            Language::TypeScript | Language::Tsx | Language::JavaScript
                        ) && matches!(dst.kind, SymbolKind::Interface | SymbolKind::TypeAlias)
                        {
                            continue;
                        }
                        resolved.push((*dst, 1.0, "imported_symbol"));
                    }
                }
            }
        }
    }

    // `@destr:<key>` / `@param:<key>`: skip every by-name tier (same file, Tauri, global) and
    // follow ONLY the destructured key into escaping closures (same file, then imported files);
    // a value-destructured key (`@destr:`) may also name an exported symbol of an imported file
    // (directly or through a re-export barrel). No match means no edge.
    if let Some((key, from_value, hint, array)) =
        destr_key.as_ref().map(|(k, v, h, a)| (k.as_str(), *v, h.as_deref(), *a))
    {
        // Array element `const [, startTransition] = useTransition()`: positional, so its own
        // name is followed ONLY to escaping closures in a file that declares the source hook
        // (any top-level symbol named `useTransition`, an alias constant included): the same
        // file first, then imported files. No test-nested helpers, exports or barrels; no hook,
        // or a hook declared elsewhere (`useNodesState()` from a package), means no edge.
        if resolved.is_empty() && array {
            let declares_hook = |fid: i64| -> bool {
                hint.is_some_and(|h| {
                    syms_by_file_name
                        .get(&(fid, h))
                        .is_some_and(|list| list.iter().any(|s| s.qualified_name() == h))
                })
            };
            let closures_in = |fid: i64| -> Vec<&ResolverSymbol> {
                if !declares_hook(fid) {
                    return Vec::new();
                }
                escaping_by_file_name
                    .get(&(fid, key))
                    .map(|list| {
                        list.iter()
                            .copied()
                            .filter(|dst| {
                                Some(dst.id) != src_sym_id
                                    && dst.qualified_name().rsplit_once_cc().is_some_and(
                                        |(owner, _)| {
                                            caller_qname.as_str() != owner
                                                && !caller_qname
                                                    .strip_prefix(owner)
                                                    .is_some_and(|rest| rest.starts_with("::"))
                                        },
                                    )
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            };
            let same = closures_in(*file_id);
            if !same.is_empty() {
                if same.len() == 1 {
                    resolved.push((same[0], 0.88, "same_file"));
                }
            } else if let Some(imps) = imports_by_path() {
                let mut hits: Vec<&ResolverSymbol> = Vec::new();
                for dst_fid in imps {
                    hits.extend(closures_in(*dst_fid));
                }
                if !hits.is_empty() && hits.len() <= 3 {
                    for dst in hits {
                        resolved.push((dst, 0.85, "imported_file"));
                    }
                }
            }
            if resolved.is_empty() {
                results.set(CallResult::NotVisible);
                continue;
            }
        }
        if resolved.is_empty() {
            // `{ mutate: save } = useSave()` where the file holding an escaping closure also
            // declares a top-level FUNCTION `useSave` (an alias constant such as
            // `export const useSave = useSavePolyfill` does not count): closures owned by
            // `useSave` win, and a closure owned by a DIFFERENT exported function is never what
            // `useSave()` returns (`useInstallOrUpdate()` vs `useReferenceSettings::mutate`).
            // Closures of non-exported functions stay (`useX = () => useXBase()` wrappers), as do
            // test-file helpers, whose flat qnames carry no owner.
            let source_owner = |fid: i64, dst: &ResolverSymbol| -> Option<bool> {
                let h = hint?;
                let (owner, _) = dst.qualified_name().rsplit_once_cc()?;
                let owner_top = owner.split("::").next().unwrap_or(owner);
                if owner_top == h {
                    return Some(true);
                }
                let defines_source = syms_by_file_name.get(&(fid, h)).is_some_and(|list| {
                    list.iter()
                        .any(|s| s.qualified_name() == h && s.kind == SymbolKind::Function)
                });
                let owner_exported = sym_by_file_qname
                    .get(&(fid, owner_top))
                    .is_some_and(|o| o.exported);
                (defines_source && owner_exported).then_some(false)
            };
            // Keep hits owned by the source function when there are any, else drop the ones
            // owned by another exported function.
            let narrow_to_source = |hits: &mut Vec<(i64, &ResolverSymbol)>| {
                if hits.iter().any(|(fid, d)| source_owner(*fid, d) == Some(true)) {
                    hits.retain(|(fid, d)| source_owner(*fid, d) == Some(true));
                } else {
                    hits.retain(|(fid, d)| source_owner(*fid, d) != Some(false));
                }
            };
            // A function never destructures its OWN closure out of a call result
            // (`useConfig() { const { handleModelChanged: h } = useConfigVision(); h() }` must not
            // pick `useConfig::handleModelChanged`), so skip same-file hits owned by the caller.
            let not_own_closure = |dst: &&ResolverSymbol| -> bool {
                if Some(dst.id) == src_sym_id {
                    return false;
                }
                match dst.qualified_name().rsplit_once_cc() {
                    Some((owner, _)) => {
                        caller_qname.as_str() != owner
                            && !caller_qname
                                .strip_prefix(owner)
                                .is_some_and(|rest| rest.starts_with("::"))
                    }
                    None => true,
                }
            };
            let mut esc_same_f: Vec<(i64, &ResolverSymbol)> = escaping_by_file_name
                .get(&(*file_id, key))
                .map(|list| {
                    list.iter().copied().filter(not_own_closure).map(|d| (*file_id, d)).collect()
                })
                .unwrap_or_default();
            narrow_to_source(&mut esc_same_f);
            let mut esc_same: Vec<&ResolverSymbol> = esc_same_f.into_iter().map(|(_, d)| d).collect();
            let test_nested_same: Vec<&ResolverSymbol> = if esc_same.is_empty() {
                repo.test_nested_by_file_name(*file_id, key)
                    .into_iter()
                    .filter(|dst| Some(dst.id) != src_sym_id)
                    .collect()
            } else {
                Vec::new()
            };
            let factory_same: Vec<&ResolverSymbol> = if esc_same.len() == 1 || !from_value {
                Vec::new()
            } else {
                same_file_factory_hits(
                    *file_id,
                    &[key, callee_name.as_str()],
                    hint,
                    hint.is_some_and(|h| {
                        file_imp_binds.is_some_and(|m| m.contains_key(h))
                            || ts_external_bindings.get(file_id).is_some_and(|s| s.contains(h))
                    }),
                    src_sym_id,
                    &syms_by_file_name,
                    &nested_by_file,
                )
            };
            if esc_same.len() == 1 {
                resolved.push((esc_same.remove(0), 0.88, "same_file"));
            } else if !factory_same.is_empty() {
                for dst in factory_same {
                    resolved.push((dst, 0.92, "same_file"));
                }
            } else if !test_nested_same.is_empty() && test_nested_same.len() <= 3 {
                // Test-nested helpers sit in `syms_by_file_name`, so the plain
                // same-file tier would give them 0.92; keep that weight.
                for dst in test_nested_same {
                    resolved.push((dst, 0.92, "same_file"));
                }
            } else if !ignored_calls.contains(key)
                && !ignored_calls.contains(key.to_ascii_lowercase().as_str())
            {
                if let Some(imps) = imports_by_path() {
                    // Escaping closures of imported files first (`{ formatTime: f } = useTimestamp()`
                    // must reach `useTimestamp::formatTime`, not an exported `formatTime` of another
                    // imported file), then exported symbols by key (`{ fetchUser } = api`).
                    let mut imp_hits_f: Vec<(i64, &ResolverSymbol)> = Vec::new();
                    for dst_fid in imps {
                        if let Some(list) = escaping_by_file_name.get(&(*dst_fid, key)) {
                            imp_hits_f.extend(list.iter().map(|d| (*dst_fid, *d)));
                        }
                        imp_hits_f.extend(
                            repo.test_nested_by_file_name(*dst_fid, key).into_iter().map(|d| (*dst_fid, d)),
                        );
                    }
                    narrow_to_source(&mut imp_hits_f);
                    let mut imp_hits: Vec<&ResolverSymbol> =
                        imp_hits_f.into_iter().map(|(_, d)| d).collect();
                    if imp_hits.is_empty() && from_value {
                        for dst_fid in imps {
                            if let Some(list) = syms_by_file_name.get(&(*dst_fid, key)) {
                                for dst in list {
                                    if dst.exported
                                        && dst.kind != SymbolKind::Method
                                        && !matches!(
                                            dst.kind,
                                            SymbolKind::Interface | SymbolKind::TypeAlias
                                        )
                                    {
                                        imp_hits.push(*dst);
                                    }
                                }
                            }
                        }
                    }
                    if imp_hits.is_empty() && from_value {
                        // `const { exportToSvg } = lib` with `lib: typeof import('pkg')`: follow
                        // the key through re-export barrels of imported files.
                        let mut seen_sids: HashSet<i64> = HashSet::new();
                        for &dst_fid in imps {
                            if let Some((_rfid, rsid)) = resolve_through_barrels(
                                dst_fid,
                                key,
                                &syms_by_file_name,
                                &barrel_star,
                                &barrel_named,
                                barrel_cache,
                            ) {
                                if let Some(dst) = sym_by_id.get(&rsid) {
                                    if dst.exported
                                        && dst.kind != SymbolKind::Method
                                        && !matches!(
                                            dst.kind,
                                            SymbolKind::Interface | SymbolKind::TypeAlias
                                        )
                                        && seen_sids.insert(dst.id)
                                    {
                                        imp_hits.push(*dst);
                                    }
                                }
                            }
                        }
                    }
                    if !imp_hits.is_empty() && imp_hits.len() <= 3 {
                        for dst in imp_hits {
                            resolved.push((dst, 0.85, "imported_file"));
                        }
                    }
                }
            }
        }
        if resolved.is_empty() {
            results.set(CallResult::NotVisible);
            continue;
        }
    }

    // 1a-ruby: Ruby receiver-less calls inside a class/module method resolve on `self`
    // in order: (1) own class's methods in same file, (2) reopened class across Ruby files,
    // (3) superclass & include/extend/prepend mixins, (4) existing fallback.
    if resolved.is_empty() && src_file.language == Language::Ruby {
        if let Some((owner, _)) = owner_caller
            .rsplit_once_cc()
            .or_else(|| owner_caller.rsplit_once('.'))
        {
            let owner_short = owner
                .rsplit_cc()
                .next()
                .unwrap_or(owner)
                .rsplit('.')
                .next()
                .unwrap_or(owner);
            let candidate_qname = format!("{}::{}", owner, callee_name);
            if let Some(dst) = sym_by_file_qname.get(&(*file_id, candidate_qname.as_str())) {
                if Some(dst.id) == src_sym_id {
                    resolved.push((*dst, 0.95, "recursive"));
                } else {
                    resolved.push((*dst, 0.96, "self_method"));
                }
            }
            // The class's own `attr_reader` / `attr_accessor` (`options[:message]`).
            if resolved.is_empty() {
                if let Some(dst) = ruby_attrs.get(&(*file_id, candidate_qname.as_str())) {
                    resolved.push((*dst, 0.96, "self_attr"));
                }
            }
            // `alias captured_by_block? captured_by_block`: the old method or attribute.
            if resolved.is_empty() && ruby_alias_names.contains(callee_name.as_str()) {
                if let Some(old) = field_type_by_owner.get(&(owner_short, format!("@alias:{callee_name}").as_str())) {
                    let old_q = format!("{owner}::{old}");
                    if let Some(dst) = sym_by_file_qname
                        .get(&(*file_id, old_q.as_str()))
                        .or_else(|| ruby_attrs.get(&(*file_id, old_q.as_str())))
                    {
                        if Some(dst.id) != src_sym_id {
                            resolved.push((*dst, 0.95, "self_alias"));
                        }
                    }
                }
            }
            if resolved.is_empty() {
                if let Some(list) = syms_by_type_method
                    .get(&(owner_short, callee_name.as_str()))
                {
                    // A reopened class has the caller's qualified owner name, not just its
                    // short name (`Grape::Middleware::Base` is not
                    // `Grape::Validations::Validators::Base`).
                    let same_owner = |qn: &str| -> bool {
                        let Some((o, _)) = qn.rsplit_once_cc() else {
                            return true;
                        };
                        o == owner
                            || o.ends_with(&format!("::{owner}"))
                            || owner.ends_with(&format!("::{o}"))
                    };
                    let reopened: Vec<&ResolverSymbol> = list
                        .iter()
                        .copied()
                        .filter(|s| {
                            Some(s.id) != src_sym_id
                                && same_owner(s.qualified_name())
                                && file_by_id
                                    .get(&s.file_id)
                                    .is_some_and(|f| f.language == Language::Ruby)
                        })
                        .collect();
                    if !reopened.is_empty() && reopened.len() <= 3 {
                        for dst in reopened {
                            resolved.push((dst, 0.95, "split_impl_self_method"));
                        }
                    }
                }
            }
            if resolved.is_empty() {
                if let Some(cls) = sym_by_file_qname.get(&(*file_id, owner)) {
                    for dst in resolve_method_in_base_ids(cls.id, callee_name) {
                        resolved.push((dst, 0.94, "inherited_self_method"));
                    }
                } else {
                    for dst in resolve_in_ancestors(
                        owner,
                        callee_name,
                        *file_id,
                        file_imports,
                        &supertypes_by_class,
                        &class_bases,
                        &syms_by_type_method,
                        &file_by_id,
                    ) {
                        resolved.push((dst, 0.94, "inherited_self_method"));
                    }
                }
            }
            // An ancestor's `attr_reader` (`config` of `RuboCop::Cop::Base` in a cop).
            if resolved.is_empty() {
                if let Some(cls) = sym_by_file_qname.get(&(*file_id, owner)) {
                    let mut seen: HashSet<i64> = HashSet::default();
                    seen.insert(cls.id);
                    let mut level: Vec<i64> = vec![cls.id];
                    for _ in 0..6 {
                        let mut next: Vec<i64> = Vec::new();
                        for id in &level {
                            for &b in resolved_bases_by_sym_id.get(id).into_iter().flatten() {
                                if !seen.insert(b) {
                                    continue;
                                }
                                let Some(base) = sym_by_id.get(&b) else {
                                    continue;
                                };
                                let qn = format!("{}::{}", base.qualified_name(), callee_name);
                                if let Some(dst) = ruby_attrs.get(&(base.file_id, qn.as_str())) {
                                    resolved.push((*dst, 0.94, "inherited_self_attr"));
                                }
                                next.push(b);
                            }
                        }
                        if !resolved.is_empty() || next.is_empty() {
                            break;
                        }
                        level = next;
                    }
                }
            }
        }
    }

    if let Some(anon_ty) = java_anon.filter(|_| resolved.is_empty()) {
        let mut hits: Vec<&ResolverSymbol> = Vec::new();
        for cls in syms_by_name.get(anon_ty).into_iter().flatten() {
            if !matches!(cls.kind, SymbolKind::Class | SymbolKind::Interface)
                || file_by_id.get(&cls.file_id).is_none_or(|f| f.language != Language::Java)
            {
                continue;
            }
            let own = methods_by_class_id.get(&(cls.id, callee_name.as_str()));
            let found: Vec<&ResolverSymbol> = match own {
                Some(l) if !l.is_empty() => l.to_vec(),
                _ => resolve_method_in_base_ids(cls.id, callee_name),
            };
            for m in found {
                if arg_count.is_none_or(|k| m.matches_arity(k)) && !hits.iter().any(|h| h.id == m.id) {
                    hits.push(m);
                }
            }
        }
        let paths: Vec<&str> = hits
            .iter()
            .map(|s| file_by_id.get(&s.file_id).map_or("", |f| f.path.as_str()))
            .collect();
        prefer_caller_tree(&mut hits, &src_file.path, &paths);
        // A few twins at most (`guava` and `android/guava` copies): more is a name too
        // common to pin down.
        if hits.len() <= 2 {
            for m in hits {
                resolved.push((m, 0.9, "anon_class_method"));
            }
        }
    }

    if rb_self_only && resolved.is_empty() {
        results.set(CallResult::NoMember);
        continue;
    }

    // 1b: Same-file symbol (plus Go same-package sibling `.go` files in the same directory)
    if resolved.is_empty() {
        if let Some(list) = syms_by_file_name.get(&(*file_id, callee_name.as_str())) {
            // Recursion: a callable calling its own name with no receiver (or matching
            // overload arity in Java/C#/C++). Keep the recursive edge with detail
            // `"recursive"` (excluded from dead-code and cycles) and never fall through
            // to a same-named symbol in another file.
            let mut self_hit: Option<&ResolverSymbol> = None;
            for dst in list {
                if matches!(
                    src_file.language,
                    Language::Java | Language::CSharp | Language::Cpp
                ) && !arg_count.map_or(true, |k| dst.matches_arity(k))
                {
                    continue;
                }
                if Some(dst.id) == src_sym_id {
                    if src_sym.is_some_and(|s| s.kind != SymbolKind::Method)
                        || matches!(
                            src_file.language,
                            Language::Java | Language::CSharp | Language::Cpp
                        )
                    {
                        self_hit = Some(*dst);
                    }
                    continue;
                }
                if matches!(
                    src_file.language,
                    Language::Rust
                        | Language::Python
                        | Language::TypeScript
                        | Language::Tsx
                        | Language::JavaScript
                ) && dst.kind == SymbolKind::Method
                {
                    continue;
                }
                if matches!(
                    src_file.language,
                    Language::TypeScript | Language::Tsx | Language::JavaScript
                ) && matches!(dst.kind, SymbolKind::Interface | SymbolKind::TypeAlias)
                {
                    continue;
                }
                resolved.push((*dst, 0.92, "same_file"));
            }
            if let Some(sh) = self_hit {
                if resolved.is_empty() {
                    resolved.push((sh, 0.95, "recursive"));
                }
            }
        }
        if resolved.is_empty()
            && matches!(
                src_file.language,
                Language::Java
                    | Language::CSharp
                    | Language::Cpp
                    | Language::Kotlin
                    | Language::Swift
            )
        {
            if let Some((owner, _)) = owner_caller
                .rsplit_once_cc()
                .or_else(|| owner_caller.rsplit_once('.'))
            {
                if let Some(cls) = sym_by_file_qname.get(&(*file_id, owner)) {
                    for dst in resolve_method_in_base_ids(cls.id, callee_name) {
                        if arg_count.map_or(true, |k| dst.matches_arity(k)) {
                            resolved.push((dst, 0.93, "inherited_self_method"));
                        }
                    }
                } else if matches!(src_file.language, Language::Kotlin | Language::Swift) {
                    let owner_short = owner.rsplit_cc().next().unwrap_or(owner);
                    if let Some(list) =
                        syms_by_type_method.get(&(owner_short, callee_name.as_str()))
                    {
                        let ext_hits: Vec<&ResolverSymbol> = list
                            .iter()
                            .copied()
                            .filter(|s| {
                                extension_visible(s.file_id)
                                    && Some(s.id) != src_sym_id
                                    && file_by_id.get(&s.file_id).is_some_and(|f| {
                                        languages_compatible(src_file.language, f.language)
                                    })
                            })
                            .collect();
                        if !ext_hits.is_empty() && ext_hits.len() <= 3 {
                            for dst in ext_hits {
                                resolved.push((dst, 0.94, "split_impl_self_method"));
                            }
                        }
                    }
                }
            }
        }
        if resolved.is_empty() {
            if let Some(list) = escaping_by_file_name.get(&(*file_id, callee_name.as_str()))
            {
                let esc_hits: Vec<&ResolverSymbol> = list
                    .iter()
                    .copied()
                    .filter(|dst| Some(dst.id) != src_sym_id)
                    .collect();
                if esc_hits.len() == 1 {
                    resolved.push((esc_hits[0], 0.88, "same_file"));
                }
            }
        }
    }
    if resolved.is_empty() && src_file.language == Language::Go {
        let src_dir = src_file
            .path
            .rsplit_once('/')
            .map(|(d, _)| d)
            .unwrap_or("");
        if let Some(siblings) = go_pkg_files_by_dir.get(src_dir) {
            for &sib_fid in siblings {
                if sib_fid == *file_id {
                    continue;
                }
                if let Some(list) = syms_by_file_name.get(&(sib_fid, callee_name.as_str())) {
                    for dst in list {
                        if Some(dst.id) != src_sym_id {
                            resolved.push((*dst, 0.92, "go_same_package"));
                        }
                    }
                }
            }
        }
    }

    // 1c: Wildcard/file-level imported symbol
    // In Python, `import rich` or `from rich.console import Console` does NOT bring
    // `rich.print` or `Console.print` into bare local scope — ONLY explicit `from mod import *`
    // (`star_imported_files`) does!
    if resolved.is_empty() && src_file.language == Language::Python {
        if let Some(star_fids) = star_imported_files.get(file_id) {
            let mut star_hits: Vec<&ResolverSymbol> = Vec::new();
            let mut seen_sids: HashSet<i64> = HashSet::new();
            for &dst_fid in star_fids {
                if let Some((_rfid, rsid)) = resolve_through_barrels(
                    dst_fid,
                    callee_name,
                    &syms_by_file_name,
                    &barrel_star,
                    &barrel_named,
                    barrel_cache,
                ) {
                    if let Some(dst) = sym_by_id.get(&rsid) {
                        if dst.kind != SymbolKind::Method && seen_sids.insert(dst.id) {
                            star_hits.push(*dst);
                        }
                    }
                }
            }
            if !star_hits.is_empty() && star_hits.len() <= 3 {
                for dst in star_hits {
                    resolved.push((dst, 0.85, "imported_file"));
                }
            }
        }
    } else if resolved.is_empty()
        && !ignored_calls.contains(callee_name.as_str())
        && !ignored_calls.contains(callee_name.to_ascii_lowercase().as_str())
    {
        if let Some(imps) = imports_by_path() {
            let mut imp_hits: Vec<&ResolverSymbol> = Vec::new();
            for dst_fid in imps {
                if let Some(list) = syms_by_file_name.get(&(*dst_fid, callee_name.as_str()))
                {
                    for dst in list {
                        // A bare `resolve()` never calls another class's method
                        // (`Container::resolve`): PHP needs `$this->` or `X::` for that.
                        if matches!(
                            src_file.language,
                            Language::Rust
                                | Language::TypeScript
                                | Language::Tsx
                                | Language::JavaScript
                                | Language::Php
                        ) && dst.kind == SymbolKind::Method
                        {
                            continue;
                        }
                        if matches!(
                            src_file.language,
                            Language::TypeScript | Language::Tsx | Language::JavaScript
                        ) && matches!(
                            dst.kind,
                            SymbolKind::Interface | SymbolKind::TypeAlias
                        ) {
                            continue;
                        }
                        imp_hits.push(*dst);
                    }
                }
            }
            if imp_hits.is_empty() {
                for dst_fid in imps {
                    if let Some(list) =
                        escaping_by_file_name.get(&(*dst_fid, callee_name.as_str()))
                    {
                        for dst in list {
                            imp_hits.push(*dst);
                        }
                    }
                }
            }
            // Swift overloads (`withTemporaryDirectory` x6) share a name: labels, closure
            // arity and `await` pick among them before the count cap.
            if src_file.language == Language::Swift && imp_hits.len() > 3 {
                if let Some(call) = call_labels {
                    let mut fit: Vec<(&ResolverSymbol, f64, &'static str)> =
                        imp_hits.iter().map(|d| (*d, 0.85, "imported_file")).collect();
                    swift_pick_overloads(&mut fit, call, &swift_sigs, &swift_targets);
                    if !fit.is_empty() {
                        imp_hits = fit.into_iter().map(|(d, _, _)| d).collect();
                    }
                }
            }
            if !imp_hits.is_empty() && imp_hits.len() <= 3 {
                // ES-module visibility gate (counted above, filtered here: removal only).
                // When every hit is gated, stop: falling through to the global tier
                // could add an edge to a different same-named symbol.
                for dst in imp_hits {
                    if !repo.invisible_to_ts_caller(src_file, dst) {
                        resolved.push((dst, 0.85, "imported_file"));
                    }
                }
                if resolved.is_empty() {
                    results.set(CallResult::NotVisible);
                    continue;
                }
            }
        }
    }

    // 1d: Cross-stack Tauri IPC bridge (`invoke("submit_item")` in TS/JS -> `src-tauri/.../lib.rs:submit_item`)
    if resolved.is_empty()
        && matches!(
            src_file.language,
            Language::TypeScript | Language::Tsx | Language::JavaScript
        )
    {
        if let Some(all_hits) = syms_by_name.get(callee_name.as_str()) {
            let tauri_hits: Vec<&ResolverSymbol> = all_hits
                .iter()
                .copied()
                .filter(|s| {
                    file_by_id
                        .get(&s.file_id)
                        .map(|f| f.path.contains("src-tauri"))
                        .unwrap_or(false)
                        && s.kind == SymbolKind::Function
                })
                .collect();
            if !tauri_hits.is_empty() && tauri_hits.len() <= 2 {
                for dst in tauri_hits {
                    resolved.push((dst, 0.95, "tauri_ipc"));
                }
            }
        }
    }
}

// Ruby class body (`class Sub < Base; self.command_name = :sub`): the caller is the file
// and `self` is the innermost class at the line; its own and its ancestors' methods
// and attributes (`class << self; attr_accessor :command_name`) are in scope.
if resolved.is_empty()
    && src_file.language == Language::Ruby
    && caller_qname == "<module>"
    && receiver.as_deref().is_none_or(|r| r.trim() == "self")
{
    let cls = ruby_classes_by_file
        .get(file_id)
        .and_then(|v| v.iter().filter(|c| c.start_line <= *line && *line <= c.end_line).max_by_key(|c| c.start_line));
    if let Some(cls) = cls {
        let mut seen: HashSet<i64> = HashSet::default();
        seen.insert(cls.id);
        let mut level: Vec<i64> = vec![cls.id];
        for depth in 0..7 {
            let mut next: Vec<i64> = Vec::new();
            for id in &level {
                let Some(c) = sym_by_id.get(id) else {
                    continue;
                };
                let q = format!("{}::{}", c.qualified_name(), callee_name);
                if let Some(dst) = sym_by_file_qname
                    .get(&(c.file_id, q.as_str()))
                    .or_else(|| ruby_attrs.get(&(c.file_id, q.as_str())))
                {
                    resolved.push((*dst, if depth == 0 { 0.96 } else { 0.94 }, "class_body_self"));
                }
                for &b in resolved_bases_by_sym_id.get(id).into_iter().flatten() {
                    if seen.insert(b) {
                        next.push(b);
                    }
                }
            }
            if !resolved.is_empty() || next.is_empty() {
                break;
            }
            level = next;
        }
    }
}

// Python callable-instance invocation (`highlighter(text)`, `self.highlighter(title)`, `c(4)`,
// closure `highlighter(...)`, local copy `h = self.h; h(...)`, module-level `top = Marker(); top(5)`):
// when calling a variable or attribute whose inferred type is a class with `__call__`
// (directly or inherited), link directly to that class's `__call__` method!
// Note: also run when Priority 1b only matched a module-level `SymbolKind::Constant` singleton
// (e.g. `top = Marker()` under `if __name__ == "__main__":`).
let only_const_matches = !resolved.is_empty()
    && resolved
        .iter()
        .all(|(s, _, _)| s.kind == SymbolKind::Constant);
if src_file.language == Language::Python && (resolved.is_empty() || only_const_matches) {
    let caller_owner_short = owner_caller
        .split("::")
        .next()
        .filter(|_| owner_caller.contains("::"))
        .or_else(|| owner_caller.rsplit_once('.').map(|(o, _)| o))
        .map(|o| o.to_string());

    let lookup_owner_field_ty = |owner: &str, fname: &str| -> Option<String> {
        recv_types
            .in_hierarchy(
                &field_type_by_owner,
                &field_owner_conflicts,
                field_types_by_name.get(fname),
                owner,
                fname,
            )
            .map(str::to_string)
    };
    // A field typed on the caller's class, its ancestors, or once in the file and imports.
    let scoped_field_ty = |fname: &str| -> Option<String> {
        recv_types
            .field(caller_owner_short.as_deref(), fname)
            .filter(|(_, src)| *src != TySource::Guess)
            .map(|(t, _)| t.to_string())
    };

    let inferred_callable_ty: Option<String> = if receiver.is_none() {
        let raw_bind = lookup_local_bind(callee_name);
        match raw_bind {
            Some(ref s) if s.starts_with("@ret:") => recv_types
                .ret(caller_owner_short.as_deref(), &s[5..])
                .map(|(t, _)| t.to_string()),
            Some(ref s) if s.starts_with("@field:") => scoped_field_ty(&s[7..]),
            Some(s) if s.starts_with('@') => None,
            other => other.map(str::to_string),
        }
    } else if let Some(recv_raw) = receiver.as_deref() {
        if recv_raw == "self" || recv_raw == "cls" {
            scoped_field_ty(callee_name.as_str())
        } else {
            let rtail = recv_raw.rsplit('.').next().unwrap_or(recv_raw);
            let r_ty = lookup_local_bind(rtail).filter(|s| !s.starts_with('@'));
            r_ty.and_then(|o| lookup_owner_field_ty(o, callee_name))
        }
    } else {
        None
    };

    if let Some(mut ty_name) = inferred_callable_ty {
        if let Some(aliased) = lookup_local_bind(&ty_name) {
            if !aliased.starts_with('@') && aliased != ty_name.as_str() {
                ty_name = aliased.to_string();
            }
        }
        let clean_ty = ty_name
            .split(['<', '['])
            .next()
            .unwrap_or(&ty_name)
            .trim()
            .rsplit_cc()
            .next()
            .unwrap_or(&ty_name)
            .to_string();
        if clean_ty
            .chars()
            .next()
            .map(|c| c.is_ascii_uppercase())
            .unwrap_or(false)
        {
            dispatch_type = Some(clean_ty.clone());
            let mut lex_cls: Option<&ResolverSymbol> = None;
            if caller_qname != "<module>" {
                let fn_cls_qname = format!("{}::{}", caller_qname, clean_ty);
                if let Some(c) = sym_by_file_qname.get(&(*file_id, fn_cls_qname.as_str())) {
                    if is_class_like(c) {
                        lex_cls = Some(*c);
                    }
                }
            }
            if lex_cls.is_none() {
                if let Some(list) = syms_by_file_name.get(&(*file_id, clean_ty.as_str())) {
                    if let Some(c) = list
                        .iter()
                        .copied()
                        .find(|s| is_class_like(s) && s.qualified_name() == clean_ty)
                        .or_else(|| list.iter().copied().find(|s| is_class_like(s)))
                    {
                        lex_cls = Some(c);
                    }
                }
            }
            if lex_cls.is_none() {
                if let Some((dst_fid, orig_name)) =
                    file_imp_binds.and_then(|m| m.get(&clean_ty))
                {
                    let lookup_name = orig_name.as_deref().unwrap_or(&clean_ty);
                    if let Some((_rfid, rsid)) = resolve_through_barrels(
                        dst_fid,
                        lookup_name,
                        &syms_by_file_name,
                        &barrel_star,
                        &barrel_named,
                        barrel_cache,
                    ) {
                        if let Some(c) = sym_by_id.get(&rsid) {
                            if is_class_like(c) {
                                lex_cls = Some(*c);
                            }
                        }
                    }
                }
            }
            let reason_label = if receiver.is_some() {
                "py_field_dunder_call"
            } else {
                "py_dunder_call"
            };
            let mut call_targets: Vec<(&ResolverSymbol, f64, &'static str)> = Vec::new();
            if let Some(cls) = lex_cls {
                dispatch_class_id = Some(cls.id);
                if let Some(mlist) =
                    methods_by_class_id.get(&(cls.id, "__call__"))
                {
                    for dst in mlist {
                        call_targets.push((*dst, 0.94, reason_label));
                    }
                }
                if call_targets.is_empty() {
                    for dst in resolve_method_in_base_ids(cls.id, "__call__") {
                        call_targets.push((dst, 0.92, reason_label));
                    }
                }
            } else if clean_ty.len() >= 2 {
                if let Some(list) =
                    syms_by_type_method.get(&(clean_ty.as_str(), "__call__"))
                {
                    if list.len() <= 2 {
                        for dst in list {
                            call_targets.push((*dst, 0.88, reason_label));
                        }
                    }
                }
                if call_targets.is_empty() {
                    for dst in resolve_in_ancestors(
                        &clean_ty,
                        "__call__",
                        *file_id,
                        file_imports,
                        &supertypes_by_class,
                        &class_bases,
                        &syms_by_type_method,
                        &file_by_id,
                    ) {
                        call_targets.push((dst, 0.88, reason_label));
                    }
                }
            }
            if !call_targets.is_empty() {
                resolved.extend(call_targets);
            }
        }
    }
}

// Kotlin: receivers of the enclosing DSL lambdas (`param("x") { get { } }`: `Route`)
// and their supertypes.
// The receiver types of the enclosing DSL lambdas with their supertypes: all of them, and
// those of the innermost lambda alone (Kotlin looks there first).
let mut lam_types: Vec<&str> = Vec::new();
let mut inner_types: Vec<&str> = Vec::new();
let mut inner_own: Vec<&str> = Vec::new();
for (level, c) in kt_lambdas.into_iter().flat_map(|l| l.split(',')).enumerate() {
    // Those of the functions the enclosing call resolved to; all same-named ones when it
    // did not resolve or they declare none.
    let mut own: Vec<&str> = Vec::new();
    for fid in kt_last_resolved.get(c).into_iter().flatten() {
        for t in kotlin_lambda_recv_by_file.get(&(*fid, c)).into_iter().flatten() {
            if !own.contains(t) {
                own.push(t);
            }
        }
    }
    let all = kotlin_lambda_recv.get(c).map_or(&[][..], |v| v.as_slice());
    for t in own.iter().chain(all) {
        if !lam_types.contains(t) {
            lam_types.push(t);
        }
    }
    if level == 0 {
        inner_own = own;
        inner_types.extend(all.iter().copied());
    }
}
fn expand<'t>(types: &mut Vec<&'t str>, sups_by: &HashMap<&str, Vec<&'t str>>) {
    let mut i = 0;
    while i < types.len() && types.len() < 32 {
        if let Some(sups) = sups_by.get(types[i]) {
            for sup in sups {
                let sup = sup.split('<').next().unwrap_or(sup).trim();
                let sup = sup.rsplit('.').next().unwrap_or(sup);
                if !types.contains(&sup) {
                    types.push(sup);
                }
            }
        }
        i += 1;
    }
}
expand(&mut lam_types, &supertypes_by_class);
// The innermost lambda's receivers in lookup order: those of the function its call
// resolved to and their supertypes first, then those of every same-named function.
expand(&mut inner_own, &supertypes_by_class);
expand(&mut inner_types, &supertypes_by_class);
for t in std::mem::take(&mut inner_types) {
    if !inner_own.contains(&t) {
        inner_own.push(t);
    }
}
inner_types = inner_own;
// A Kotlin bare call never reaches a private member of an unrelated class in another
// file (`forEachSegment { }` in `SegmentedByteString` is not `Buffer`'s private one).
if src_file.language == Language::Kotlin && receiver.is_none() && !kt_infix && !resolved.is_empty() {
    let related = |o: &str| owner_caller.split("::").any(|seg| seg == o) || lam_types.contains(&o);
    resolved.retain(|(d, _, _)| {
        !(d.kind == SymbolKind::Method
            && !d.exported
            && !d.is_kt_ext()
            && d.file_id != *file_id
            && d.qualified_name()
                .rsplit_once_cc()
                .is_some_and(|(o, _)| !related(o.rsplit_cc().next().unwrap_or(o))))
    });
}
// Kotlin extension function (`fun Buffer.commonRangeEquals(..)`) called on a receiver of
// unknown type (`file.toPath().sink()`), on the implicit receiver of a lambda
// (`test { client -> }`), on `this` (a bare call inside the extended class) or infix
// (`b and 0xff`): the extensions of that name whose parameters fit the call, when at most
// three do. A typed receiver takes only extensions of its type or its supertypes.
if resolved.is_empty() && src_file.language == Language::Kotlin {
    let hint = dispatch_type.as_deref().map(|t| t.split('<').next().unwrap_or(t).trim());
    // A receiver naming a top-level property (`ByteArrayPool.useInstance { }`) has the
    // property's declared type.
    let val_ty = receiver
        .as_deref()
        .filter(|r| !r.is_empty() && r.chars().all(|c| c.is_alphanumeric() || c == '_') && !hint.is_some_and(|t| known_class_names.contains(t)))
        .and_then(|r| {
            let mut tys = free_fn_return_types_by_name
                .get(r)?
                .iter()
                .filter(|(fid, _)| kotlin_fn_visible(*fid, r))
                .map(|(_, t)| *t);
            let first = tys.next()?;
            tys.all(|t| t == first).then_some(first)
        });
    let hint = val_ty.or(hint);
    let mut hint_types: Vec<&str> = Vec::new();
    if let Some(t) = hint {
        hint_types.push(t.rsplit(['.', ':']).next().unwrap_or(t));
        let mut i = 0;
        while i < hint_types.len() && hint_types.len() < 32 {
            if let Some(sups) = supertypes_by_class.get(hint_types[i]) {
                for sup in sups {
                    let sup = sup.split('<').next().unwrap_or(sup).trim();
                    if !hint_types.contains(&sup) {
                        hint_types.push(sup);
                    }
                }
            }
            i += 1;
        }
    }
    let hint_is_repo = hint_types.first().is_some_and(|t| known_class_names.contains(t));
    // A member of an implicit lambda receiver (`routing { route("/x") }` on `Routing`).
    // Only the innermost lambda's: an outer lambda's member loses to an extension of the
    // inner receiver (`application { install(X) }` in `testApplication { }`).
    if !inner_types.is_empty() {
        let mut members: Vec<&ResolverSymbol> = Vec::new();
        for t in &inner_types {
            // A nested receiver (`Parameters.Builder`) is looked up by its last segment
            // and must match the member's whole owner.
            let (key_t, full) = match t.rsplit_once('.') {
                Some((_, last)) => (last, Some(t.replace('.', "::"))),
                None => (*t, None),
            };
            for s in syms_by_type_method.get(&(key_t, callee_name.as_str())).into_iter().flatten() {
                if let Some(full) = &full {
                    let owner = s.qualified_name().rsplit_once_cc().map_or("", |(o, _)| o);
                    if !(owner == full || owner.strip_suffix(full.as_str()).is_some_and(|p| p.ends_with("::"))) {
                        continue;
                    }
                }
                if !s.is_kt_ext()
                    && Some(s.id) != src_sym_id
                    && arg_count.is_none_or(|k| s.matches_arity(k))
                    && file_by_id.get(&s.file_id).is_some_and(|f| f.language == Language::Kotlin)
                    && !members.iter().any(|m| m.id == s.id)
                {
                    members.push(*s);
                }
            }
            if !members.is_empty() {
                break;
            }
        }
        if members.len() == 1 {
            resolved.push((members[0], 0.8, "kotlin_lambda_member"));
        } else if members.len() <= 3 {
            for dst in members {
                resolved.push((dst, 0.7, "kotlin_lambda_member"));
            }
        }
    }
    let all = syms_by_name.get(callee_name.as_str());
    // A bare call to a plain top-level function of that name is no extension call.
    let plain_fn = receiver.is_none()
        && !kt_infix
        && all.into_iter().flatten().any(|s| {
            s.kind == SymbolKind::Function
                && !s.is_kt_ext()
                && Some(s.id) != src_sym_id
                && !closed_here(s)
                && arg_count.is_none_or(|k| s.matches_arity(k))
                && kotlin_fn_visible(s.file_id, callee_name.as_str())
                && file_by_id.get(&s.file_id).is_some_and(|f| f.language == Language::Kotlin)
        });
    fn ext_ty(s: &ResolverSymbol) -> Option<&str> {
        (s.kind == SymbolKind::Method)
            .then(|| s.qualified_name().rsplit_once_cc().map(|(o, _)| o.rsplit_cc().next().unwrap_or(o)))
            .flatten()
    }
    let generic = |t: &str| t.len() == 1 && t.starts_with(|c: char| c.is_ascii_uppercase());
    let mut hits: Vec<&ResolverSymbol> = if !resolved.is_empty() {
        Vec::new()
    } else {
        all.into_iter()
            .flatten()
            .copied()
            .filter(|s| {
                s.is_kt_ext()
                    && Some(s.id) != src_sym_id
                    && arg_count.is_none_or(|k| s.matches_arity(k))
                    && file_by_id.get(&s.file_id).is_some_and(|f| f.language == Language::Kotlin)
                    && match (hint, ext_ty(s)) {
                        (None, _) => true,
                        (Some(_), None) => !hint_is_repo,
                        (Some(_), Some(e)) => {
                            generic(e) || e == "Any" || hint_types.contains(&e) || (hint_is_repo && !known_class_names.contains(e))
                        }
                    }
            })
            .collect()
    };
    if hits.iter().any(|s| ext_ty(s).is_some_and(|e| lam_types.contains(&e))) {
        hits.retain(|s| ext_ty(s).is_some_and(|e| lam_types.contains(&e)));
    } else if plain_fn {
        // An extension of an implicit lambda receiver wins over a top-level function;
        // any other extension does not.
        hits.clear();
    }
    if hits.len() > 1 {
        // Prefer extensions of the enclosing class for a bare call (`this` is implicit).
        if receiver.is_none() && !kt_infix {
            let owner = owner_caller.rsplit_once_cc().map(|(o, _)| o.rsplit_cc().next().unwrap_or(o));
            if let Some(o) = owner {
                if hits.iter().any(|s| ext_ty(s) == Some(o)) {
                    hits.retain(|s| ext_ty(s) == Some(o));
                }
            }
        }
    }
    let visible: Vec<&ResolverSymbol> = hits
        .iter()
        .copied()
        .filter(|s| extension_visible(s.file_id) || kotlin_fn_visible(s.file_id, callee_name.as_str()))
        .collect();
    // An extension from another package is callable only through an import.
    let mut hits = visible;
    if hits.len() > 1 && !src_is_test {
        hits.retain(|d| !d.is_test && !file_by_id.get(&d.file_id).is_some_and(|f| f.is_test));
    }
    // Extensions of different types while the receiver's type is unknown
    // (`x.buffer()` on `Source` or `Sink`): any pick is a guess, so none is linked.
    if hint.is_none() && hits.len() > 1 && !hits.iter().any(|s| ext_ty(s).is_some_and(|e| lam_types.contains(&e))) {
        // A builtin-type extension (`fun Int.f()`) is a `Function` without its type.
        let first = ext_ty(hits[0]);
        if hits.iter().any(|s| ext_ty(s) != first || s.kind == SymbolKind::Function) {
            hits.clear();
        }
    }
    // An infix call on a builtin type (`b and 0xff`): the left operand's type is unknown
    // and the standard library defines the same operators for the other types.
    if kt_infix
        && hits.iter().any(|s| {
            s.kind == SymbolKind::Function
                || ext_ty(s).is_some_and(|e| {
                matches!(
                    e,
                    "Byte" | "Short" | "Int" | "Long" | "Float" | "Double" | "Char" | "Boolean" | "String"
                        | "UByte" | "UShort" | "UInt" | "ULong" | "Number" | "CharSequence"
                )
            })
        })
    {
        hits.clear();
    }
    if hits.len() == 1 {
        resolved.push((hits[0], 0.7, "kotlin_ext"));
    } else if hits.len() <= 3 {
        for dst in hits {
            resolved.push((dst, 0.6, "kotlin_ext"));
        }
    }
}

// Several candidates of a bare call in DSL lambdas: those of the lambdas' receivers.
if resolved.len() > 1 && !lam_types.is_empty() {
    let owner_of = |d: &ResolverSymbol| -> bool {
        d.qualified_name()
            .rsplit_once_cc()
            .is_some_and(|(o, _)| lam_types.contains(&o.rsplit_cc().next().unwrap_or(o)))
    };
    if resolved.iter().any(|(d, _, _)| owner_of(d)) {
        resolved.retain(|(d, _, _)| owner_of(d));
    }
}

// Priority 5: Conservative global name fallback ONLY if unambiguous, same language family,
// Cargo.toml-reachable, non-`self.` receiver, and visibility/kind-compatible.
// Note: `unique_global` uses `weight = 0.55` (< 0.80 cycle gate), so `cycles` ignores it
// while `impact`, `path`, and `find` follow genuine unique domain calls (`writer.remove_unused_images`).
// For untyped dot-instance calls (`x.foo()`), we require:
//   - target is NOT a free `Function` (blocks `meta.is_file()` -> `mcp/clients.rs:is_file`)
//   - target is `exported` (blocks cross-file private `Zones::when` from GPUI `.when()`)
//   - distinctive domain name (`snake_case` >= 7 chars OR any name >= 10 chars, blocking
//     short fluent/builder methods like `.when()`, `.child()`, `.flex()`, `.focus()`, `.clear()`)
let callee_lower = callee_name.to_ascii_lowercase();
let is_dot_instance_call = receiver
    .as_deref()
    .map(|r| {
        // A call-result chain (`Type.factory().m()`) is an instance call on the result.
        let r = if recv_is_call { r.rsplit('.').next().unwrap_or(r) } else { r };
        !r.contains("::")
            && r.chars()
                .next()
                .map(|c| c.is_ascii_lowercase() || c == '_')
                .unwrap_or(false)
    })
    .unwrap_or(false);
let is_explicit_type_recv = recv_new_obj.is_none() && receiver
    .as_deref()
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
    .unwrap_or(false);
let dot_name_is_distinctive =
    (callee_name.contains('_') && callee_name.len() >= 7) || callee_name.len() >= 10;
if resolved.is_empty()
    && !kt_infix
    && !is_self_recv_call
    && !is_explicit_type_recv
    && (!has_known_external_type || external_type_is_guess)
    && (!is_dot_instance_call || dot_name_is_distinctive)
    && callee_name.len() >= 4
    && !ignored_calls.contains(callee_name.as_str())
    && !ignored_calls.contains(callee_lower.as_str())
{
    if let Some(all_hits) = syms_by_name.get(callee_name.as_str()) {
        let code_hits: Vec<&ResolverSymbol> = all_hits
            .iter()
            .copied()
            .filter(|s| {
                // The caller itself stays in the candidate list for bare calls (see below);
                // receiver calls (`self.inner.flush()` inside `flush`) are delegation, not recursion.
                if s.kind == SymbolKind::Heading
                    || (receiver.is_some() && Some(s.id) == src_sym_id)
                {
                    return false;
                }
                let Some(df) = file_by_id.get(&s.file_id) else {
                    return false;
                };
                if !languages_compatible(src_file.language, df.language) {
                    return false;
                }
                if receiver.is_none()
                    && matches!(
                        src_file.language,
                        Language::Rust
                            | Language::Python
                            | Language::TypeScript
                            | Language::Tsx
                            | Language::JavaScript
                    )
                    && s.kind == SymbolKind::Method
                {
                    return false;
                }
                if src_file.language == Language::Rust {
                    if !rust_ws.can_reach(&src_file.path, &df.path, src_is_test) {
                        return false;
                    }
                    let same_crate = rust_ws.crate_prefix_of(&src_file.path)
                        == rust_ws.crate_prefix_of(&df.path);
                    let is_crate_visible = s.exported || (same_crate && s.is_pub_vis());
                    // Truly private Rust symbols cannot be called across files/modules via global fallback;
                    // `pub(crate)` / `pub(super)` symbols ARE callable across files within the same crate!
                    if !is_crate_visible
                        && s.file_id != *file_id
                        && !rust_private_visible(&df.path, &src_file.path)
                    {
                        return false;
                    }
                    if is_dot_instance_call
                        && (s.kind == SymbolKind::Function
                            || !s.has_rust_self_param()
                            || (!is_crate_visible && s.file_id != *file_id))
                    {
                        return false;
                    }
                } else if is_dot_instance_call
                    && (s.kind == SymbolKind::Function
                        || (!s.exported && s.file_id != *file_id))
                {
                    return false;
                }
                true
            })
            .collect();
        // A bare call whose candidates include the caller itself is recursion: with the caller
        // counted there is no unique hit, so two identical recursive functions in two files never
        // link to each other.
        let code_hits: Vec<&ResolverSymbol> =
            if code_hits.iter().any(|s| Some(s.id) == src_sym_id) {
                Vec::new()
            } else {
                code_hits
            };
        let prod_hits: Vec<&ResolverSymbol> = code_hits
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
        let effective_hits = if !prod_hits.is_empty() {
            prod_hits
        } else if !src_is_test {
            // Production code must NEVER fall back to test fixtures (`tests/...`)
            Vec::new()
        } else {
            code_hits
        };
        let nested_comp = if receiver.is_none()
            && matches!(
                src_file.language,
                Language::TypeScript | Language::Tsx | Language::JavaScript
            )
        {
            nested_name_counts
                .get(callee_name.as_str())
                .copied()
                .unwrap_or(0)
        } else {
            0
        };
        // ES-module visibility gate: candidates still count toward the ambiguity caps above
        // (a name declared in many files stays ambiguous), but an edge is never emitted to a
        // non-exported top-level declaration of another ES module. The gate only removes edges.
        if effective_hits.len() == 1 && nested_comp == 0 {
            if !repo.hidden_from_global(src_file, effective_hits[0]) {
                resolved.push((effective_hits[0], 0.55, "unique_global"));
            }
        } else if receiver.is_none() && effective_hits.len() + nested_comp <= 3 {
            let exported: Vec<&ResolverSymbol> =
                effective_hits.iter().copied().filter(|s| s.exported).collect();
            let (chosen, chosen_total): (Vec<&ResolverSymbol>, usize) =
                if !exported.is_empty() {
                    let n = exported.len();
                    (exported, n)
                } else {
                    let n = effective_hits.len() + nested_comp;
                    (effective_hits, n)
                };
            if chosen_total <= 2 {
                for dst in chosen {
                    if !repo.hidden_from_global(src_file, dst) {
                        resolved.push((dst, 0.35, "low_conf_global"));
                    }
                }
            }
        }
    }
}

// However the receiver was typed.
resolved.retain(|(dst, _, _)| !closed_here(dst));

// `import kotlinx.coroutines.delay`: a call by that name is the library's, so a repo
// declaration found by name alone is not it. What the calling class, its supertypes or the
// receiver's type prove stays. In Java and PHP an import names bare calls only; in Kotlin
// extension functions as well.
if (receiver.is_none() || src_file.language == Language::Kotlin)
    && !resolved.is_empty()
    && library_types.library_names.contains(&(*file_id, callee_name.as_str()))
{
    // In this file: a function, or a method of a class around the call.
    let around = |dst: &ResolverSymbol| {
        dst.file_id == *file_id
            && dst.qualified_name().rsplit_once_cc().is_none_or(|(class, _)| {
                let class = class.strip_suffix("::Companion").unwrap_or(class);
                caller_qname.strip_prefix(class).is_some_and(|rest| rest.starts_with("::"))
            })
    };
    resolved.retain(|(dst, _, why)| {
        around(dst)
            || !matches!(
                *why,
                "same_file"
                    | "unique_global"
                    | "low_conf_global"
                    | "imported_file"
                    | "imported_file_method"
                    | "imported_file_method_multi"
                    | "kotlin_ext"
            )
    });
}

// Polymorphic dispatch: when a call resolves to a base-class method (e.g.
// `transport.handle_request(...)` -> `BaseTransport::handle_request`), also link to
// subclass overrides (`MockTransport::handle_request`, `WSGITransport::handle_request`, ...)
// at weight 0.78 (< 0.80 cycle gate so cycles stays cycle-free while impact/dead see overrides).
let path_of = |m: &ResolverSymbol| file_by_id.get(&m.file_id).map_or("", |f| f.path.as_str());
let mut overrides_left_out = false;
if !resolved.is_empty() {
    // Java: a subclass method with other parameter types is another overload.
    let other_overload = |base: &ResolverSymbol, sub: &ResolverSymbol| {
        let params = |m: &ResolverSymbol| java_overload_params.get(&m.id);
        src_file.language == Language::Java
            && matches!((params(base), params(sub)), (Some(b), Some(s)) if !b.may_override(s))
    };
    let mut poly_overrides: Vec<&ResolverSymbol> = Vec::new();
    let mut existing_ids: HashSet<i64> = resolved.iter().map(|(s, _, _)| s.id).collect();
    for (dst, _w, reason) in &resolved {
        // A Java static method (`ImmutableMultiset.copyOf`) is hidden by a subclass's
        // same-signature one, never overridden.
        if dst.kind != SymbolKind::Method
            || anon_super.is_some()
            || (dst.is_static() && src_file.language == Language::Java)
            || !matches!(
                *reason,
                "typed_recv_scoped"
                    | "typed_recv_global"
                    | "typed_recv_inherited"
                    | "self_method"
                    | "inherited_self_method"
                    | "imported_file_method"
                    | "same_file_method"
                    | "py_dunder_call"
                    | "py_field_dunder_call"
            )
        {
            continue;
        }
        let Some((base_owner, _)) = dst
            .qualified_name()
            .rsplit_once_cc()
            .or_else(|| dst.qualified_name().rsplit_once('.'))
        else {
            continue;
        };
        // Rule: for an object of static type `T`, link to the method `T` inherits plus
        // overrides in subclasses of `T` ONLY — never sibling subclasses of `T`'s base!
        // Prefer exact `dispatch_class_id` traversal over `resolved_subs_by_sym_id` so
        // same-named test classes (`Model`) never inherit subclasses from unrelated files.
        let mut found_for_base: Vec<&ResolverSymbol> = Vec::new();
        if let Some(root_cls_id) = dispatch_class_id {
            let mut visited_ids: HashSet<i64> = HashSet::new();
            let mut id_q: std::collections::VecDeque<(i64, usize)> =
                std::collections::VecDeque::new();
            visited_ids.insert(root_cls_id);
            id_q.push_back((root_cls_id, 0));
            while let Some((cur_id, depth)) = id_q.pop_front() {
                if depth >= 4 {
                    continue;
                }
                if let Some(subs) = resolved_subs_by_sym_id.get(&cur_id) {
                    for &sub_id in subs {
                        if !visited_ids.insert(sub_id) {
                            continue;
                        }
                        if let Some(ov_list) =
                            methods_by_class_id.get(&(sub_id, dst.name()))
                        {
                            for ov in ov_list {
                                if existing_ids.contains(&ov.id)
                                    || Some(ov.id) == src_sym_id
                                    || other_overload(dst, ov)
                                {
                                    continue;
                                }
                                let Some(df) = file_by_id.get(&ov.file_id) else {
                                    continue;
                                };
                                if !languages_compatible(src_file.language, df.language) {
                                    continue;
                                }
                                if !src_is_test && (ov.is_test || df.is_test) {
                                    continue;
                                }
                                found_for_base.push(*ov);
                            }
                        }
                        id_q.push_back((sub_id, depth + 1));
                    }
                }
            }
        } else {
            let root_type = dispatch_type.as_deref().unwrap_or(base_owner);
            if !subclasses_by_base.contains_key(root_type) {
                continue;
            }
            let mut visited_subs: HashSet<String> = HashSet::new();
            let mut sub_q: std::collections::VecDeque<(String, usize)> =
                std::collections::VecDeque::new();
            visited_subs.insert(root_type.to_string());
            sub_q.push_back((root_type.to_string(), 0));
            while let Some((cur, depth)) = sub_q.pop_front() {
                if depth >= 4 {
                    continue;
                }
                if let Some(subs) = subclasses_by_base.get(cur.as_str()) {
                    for sub in subs {
                        if !visited_subs.insert(sub.to_string()) {
                            continue;
                        }
                        if let Some(ov_list) =
                            syms_by_type_method.get(&(*sub, dst.name()))
                        {
                            for ov in ov_list {
                                if existing_ids.contains(&ov.id)
                                    || Some(ov.id) == src_sym_id
                                    || other_overload(dst, ov)
                                {
                                    continue;
                                }
                                let Some(df) = file_by_id.get(&ov.file_id) else {
                                    continue;
                                };
                                if !languages_compatible(src_file.language, df.language) {
                                    continue;
                                }
                                if !src_is_test && (ov.is_test || df.is_test) {
                                    continue;
                                }
                                found_for_base.push(*ov);
                            }
                        }
                        sub_q.push_back((sub.to_string(), depth + 1));
                    }
                }
            }
        }
        if src_file.language == Language::Java {
            let paths: Vec<&str> = found_for_base.iter().map(|m| path_of(m)).collect();
            prefer_caller_tree(&mut found_for_base, &src_file.path, &paths);
        }
        overrides_left_out |= found_for_base.len() > 10;
        if !found_for_base.is_empty() && found_for_base.len() <= 10 {
            for ov in found_for_base {
                if existing_ids.insert(ov.id) {
                    poly_overrides.push(ov);
                }
            }
        }
    }
    for ov in poly_overrides {
        resolved.push((ov, 0.78, "polymorphic_override"));
    }
}
// Java: a call reaches one copy of a class, the one in the caller's tree.
if src_file.language == Language::Java && resolved.len() > 1 {
    let paths: Vec<&str> = resolved.iter().map(|(m, _, _)| path_of(m)).collect();
    prefer_caller_tree(&mut resolved, &src_file.path, &paths);
}

// Kotlin multiplatform: a declaration in a source set of another platform family is not
// visible to the caller (a `jvmTest` call never reaches a `nonJvmMain` or `nativeMain` one).
if src_file.language == Language::Kotlin && resolved.len() > 1 {
    let visible = |d: &ResolverSymbol| {
        file_by_id
            .get(&d.file_id)
            .is_none_or(|f| f.language != Language::Kotlin || kotlin_platforms_compatible(&src_file.path, &f.path))
    };
    if resolved.iter().any(|(d, _, _)| visible(d)) {
        resolved.retain(|(d, _, _)| visible(d));
    }
}

// Kotlin multiplatform: a call that reaches an `actual` declaration also calls its
// `expect` declaration (same package, same name and kind); common code calling the
// `expect` stays a caller of each platform's `actual`.
if src_file.language == Language::Kotlin && resolved.iter().any(|(d, _, _)| d.is_kt_actual()) {
    let mut seen: HashSet<i64> = resolved.iter().map(|(d, _, _)| d.id).collect();
    let mut extra: Vec<(&ResolverSymbol, f64, &'static str)> = Vec::new();
    for &(d, w, why) in resolved.iter() {
        if !d.is_kt_actual() {
            continue;
        }
        let expect = syms_by_name.get(d.name()).into_iter().flatten().copied().find(|e| {
            e.is_kt_expect()
                && e.kind == d.kind
                && e.qualified_name() == d.qualified_name()
                && kotlin_package.get(&e.file_id) == kotlin_package.get(&d.file_id)
        });
        if let Some(e) = expect {
            if seen.insert(e.id) {
                extra.push((e, w, why));
            }
        }
    }
    resolved.extend(extra);
}
// Kotlin bare call: a top-level function it cannot see (another package, not imported)
// gives way to the ones it can (`makeString(n)` with `import io.ktor.client.tests.utils.*`).
if src_file.language == Language::Kotlin
    && receiver.is_none()
    && !kt_infix
    && resolved.iter().any(|(d, _, _)| {
        d.kind == SymbolKind::Function
            && !d.qualified_name().contains("::")
            && !kotlin_fn_visible(d.file_id, d.name())
    })
{
    let visible: Vec<&ResolverSymbol> = syms_by_name
        .get(callee_name.as_str())
        .into_iter()
        .flatten()
        .copied()
        .filter(|s| {
            s.kind == SymbolKind::Function
                && !s.qualified_name().contains("::")
                && !s.is_kt_ext()
                && Some(s.id) != src_sym_id
                && !closed_here(s)
                && arg_count.is_none_or(|k| s.matches_arity(k))
                && kotlin_fn_visible(s.file_id, s.name())
                && file_by_id.get(&s.file_id).is_some_and(|f| f.language == Language::Kotlin)
        })
        .collect();
    if !visible.is_empty() && visible.len() <= 3 {
        resolved.clear();
        let w = if visible.len() == 1 { 0.8 } else { 0.6 };
        for dst in visible {
            resolved.push((dst, w, "kotlin_visible_fn"));
        }
    } else if !visible.is_empty() {
        resolved.clear();
    }
}

// The overrides and `actual` declarations added above can be private too.
resolved.retain(|(dst, _, _)| !closed_here(dst));

if matches!(
    src_file.language,
    Language::Java | Language::CSharp | Language::Cpp
) {
    if let Some(argc) = arg_count {
        resolved.retain(|(dst, _, reason)| {
            if matches!(*reason, "csharp_ext_method" | "csharp_ext_untyped") {
                dst.matches_arity(argc.saturating_add(1))
            } else {
                dst.matches_arity(argc)
            }
        });
        // More than three C# extension overloads fit the argument count (Polly's
        // `WaitAndRetryAsync`: 17 fit two arguments) and differ in parameter types the
        // resolver does not know: any pick is a guess, and impact lists the site as
        // unresolved instead.
        let is_ext = |r: &str| matches!(r, "csharp_ext_method" | "csharp_ext_untyped");
        if src_file.language == Language::CSharp && resolved.iter().filter(|(_, _, r)| is_ext(r)).count() > 3 {
            resolved.retain(|(_, _, r)| !is_ext(r));
        }
    }
}

if src_file.language == Language::C && resolved.len() == 1 {
    let header = resolved[0].0;
    if module_bindings.get(&header.file_id)
        .and_then(|b| b.get(header.name()))
        .is_some_and(|v| v == "@conditional_extern")
    {
        if let Some(defs) = syms_by_name.get(header.name()) {
            let mut external = defs.iter().copied().filter(|s| {
                s.kind == SymbolKind::Function && s.exported
                    && file_by_id.get(&s.file_id).is_some_and(|f| f.path.ends_with(".c"))
                    && imported_files.get(&s.file_id).is_some_and(|ids| ids.contains(&header.file_id))
                    && arg_count.is_none_or(|k| s.matches_arity(k))
            });
            if let (Some(def), None) = (external.next(), external.next()) {
                resolved[0] = (def, 0.94, "conditional_extern");
            }
        }
    }
}

// Swift finds a bare name in the innermost enclosing type first: its members shadow
// same-named members of sibling or outer types (`emit(...)` inside one container of a
// file that declares `emit` in three).
if src_file.language == Language::Swift && receiver.is_none() && resolved.len() > 1 {
    let depth = |d: &ResolverSymbol| {
        d.qualified_name()
            .rsplit_once_cc()
            .filter(|(owner, _)| {
                caller_qname
                    .as_str()
                    .strip_prefix(owner)
                    .is_some_and(|rest| rest.starts_with("::"))
            })
            .map_or(0, |(owner, _)| owner.len())
    };
    let best = resolved.iter().map(|(d, _, _)| depth(d)).max().unwrap_or(0);
    if best > 0 {
        resolved.retain(|(d, _, _)| depth(d) == best);
    }
}
// A function declared inside the caller's body shadows same-named local functions of
// other bodies (`localExecute` in two test methods of one class).
if src_file.language == Language::Swift && receiver.is_none() && resolved.len() > 1 {
    if let Some(s) = src_sym {
        let local = |d: &ResolverSymbol| {
            d.file_id == s.file_id
                && d.id != s.id
                && s.start_line <= d.start_line
                && d.end_line <= s.end_line
        };
        if resolved.iter().any(|(d, _, _)| local(d)) {
            resolved.retain(|(d, _, _)| local(d));
        }
    }
}
if let (Language::Swift, Some(call)) = (src_file.language, call_labels) {
    if resolved.iter().any(|(d, _, _)| swift_sigs.contains_key(&d.id)) {
        let before = resolved.clone();
        swift_pick_overloads(&mut resolved, call, &swift_sigs, &swift_targets);
        if resolved.is_empty() {
            // No overload of the resolved type fits the labels: the callee is a
            // member its protocols or superclasses add (`emit(warning:)` from a
            // protocol extension when the type declares only `emit(_:)`).
            let mut seen: HashSet<i64> = HashSet::new();
            for (d, w, _) in &before {
                let Some((owner_q, _)) = d.qualified_name().rsplit_once_cc() else {
                    continue;
                };
                let owner_short = owner_q.rsplit_cc().next().unwrap_or(owner_q);
                let mut queue: Vec<(i64, usize)> = syms_by_name
                    .get(owner_short)
                    .into_iter()
                    .flatten()
                    .filter(|o| {
                        o.qualified_name() == owner_q
                            && swift_targets.contains_key(&o.file_id)
                            && is_class_like(o)
                    })
                    .map(|o| (o.id, 0))
                    .collect();
                let mut visited: HashSet<i64> = queue.iter().map(|q| q.0).collect();
                while let Some((cid, depth)) = queue.pop() {
                    if depth >= 4 {
                        continue;
                    }
                    for &base_id in resolved_bases_by_sym_id.get(&cid).into_iter().flatten() {
                        if !visited.insert(base_id) {
                            continue;
                        }
                        let Some(base) = sym_by_id.get(&base_id) else {
                            continue;
                        };
                        for m in syms_by_type_method
                            .get(&(base.name(), callee_name.as_str()))
                            .into_iter()
                            .flatten()
                        {
                            if swift_targets.contains_key(&m.file_id)
                                && Some(m.id) != src_sym_id
                                && seen.insert(m.id)
                            {
                                resolved.push((*m, *w, "typed_recv_inherited"));
                            }
                        }
                        queue.push((base_id, depth + 1));
                    }
                }
            }
            swift_pick_overloads(&mut resolved, call, &swift_sigs, &swift_targets);
        }
    }
}

if src_file.language == Language::Kotlin && !resolved.is_empty() {
    let mut fids: Vec<i64> = resolved.iter().map(|(d, _, _)| d.file_id).collect();
    fids.dedup();
    kt_last_resolved.insert(callee_name_s, fids);
}
if resolved.is_empty() {
    results.set(if local_object {
        CallResult::LocalValue
    } else if external_type_is_guess || external_type_unproven {
        CallResult::OutsideGuess
    } else if let Some(class) = super_of {
        let bases = resolved_bases_by_sym_id.get(&class).into_iter().flatten();
        if bases.into_iter().any(|&base| repo.may_have_member(base, callee_name.as_str(), src_file.language)) {
            CallResult::MemberUnclear
        } else if library_below.contains(&class) {
            CallResult::LibraryMember
        } else {
            CallResult::NoMember
        }
    } else if let Some(class) = dispatch_class_id.filter(|_| is_self_recv_call || has_known_external_type || type_is_declared) {
        if repo.may_have_member(class, callee_name.as_str(), src_file.language) {
            CallResult::MemberUnclear
        } else if library_below.contains(&class) {
            CallResult::LibraryMember
        } else if type_is_declared {
            CallResult::NoMember
        } else {
            CallResult::UnclearType
        }
    } else if has_known_external_type {
        CallResult::Outside
    } else if let Some(ty) = dispatch_type.as_deref() {
        if known_class_names.contains(ty) { CallResult::UnclearType } else { CallResult::OutsideGuess }
    } else if receiver.is_some() || kt_infix || kt_lambdas.is_some() {
        CallResult::NoType
    } else {
        CallResult::NotVisible
    });
} else if overrides_left_out {
    results.set(CallResult::Capped);
}
let mut emitted_static_class_refs: HashSet<i64> = HashSet::new();
for (dst, weight, reason) in resolved {
    let eff_reason = if Some(dst.id) == src_sym_id {
        "recursive"
    } else {
        reason
    };
    edges.push(ResolvedEdge {
        src_file_id: *file_id,
        dst_file_id: dst.file_id,
        src_symbol_id: src_sym_id,
        dst_symbol_id: Some(dst.id),
        kind: EdgeKind::Calls,
        weight,
        line: Some(*line),
        detail: Cow::Borrowed(eff_reason),
    });

    // When a call explicitly names a class/struct (`TidbService.method(...)`, `MyType::new(...)`),
    // also emit a `References` edge to the owner Class/Struct symbol so `impact TidbService`
    // surfaces static/class method call sites without affecting instance calls (`svc.method()`).
    // Not Swift: `Type.member(...)` there calls `member` and never constructs `Type`,
    // so the bench and agents read a `Type` edge as a wrong caller.
    if is_explicit_type_recv
        && dst.kind == SymbolKind::Method
        && reason != "polymorphic_override"
        && src_file.language != Language::Swift
    {
        let owner_cls: Option<&ResolverSymbol> = dispatch_class_id
            .and_then(|cid| sym_by_id.get(&cid).copied())
            .or_else(|| {
                dst.qualified_name()
                    .rsplit_once_cc()
                    .and_then(|(owner_q, _)| {
                        sym_by_file_qname.get(&(dst.file_id, owner_q)).copied()
                    })
            })
            .filter(|c| {
                matches!(
                    c.kind,
                    SymbolKind::Class
                        | SymbolKind::Struct
                        | SymbolKind::Interface
                        | SymbolKind::Trait
                )
            })
            // The class the call names: `HeadersDataPool.borrow()` on an object that
            // inherits `borrow` from `DefaultPool` names `HeadersDataPool`, not `DefaultPool`.
            .filter(|c| {
                let named = receiver
                    .as_deref()
                    .map(|r| {
                        let r = r.trim().trim_end_lit("::");
                        let r = r.split('<').next().unwrap_or(r);
                        r.rsplit_cc().next().unwrap_or(r).rsplit('.').next().unwrap_or(r).trim()
                    })
                    .unwrap_or("");
                named.is_empty()
                    || matches!(named, "Self" | "Companion")
                    || !named.starts_with(|ch: char| ch.is_uppercase())
                    || c.name() == named
            });
        if let Some(cls) = owner_cls {
            let is_same_owner = *file_id == cls.file_id
                && owner_caller
                    .rsplit_once_cc()
                    .or_else(|| owner_caller.rsplit_once('.'))
                    .map(|(o, _)| o == cls.qualified_name() || o == cls.name())
                    .unwrap_or(false);
            if Some(cls.id) != src_sym_id
                && !is_same_owner
                && emitted_static_class_refs.insert(cls.id)
            {
                edges.push(ResolvedEdge {
                    src_file_id: *file_id,
                    dst_file_id: cls.file_id,
                    src_symbol_id: src_sym_id,
                    dst_symbol_id: Some(cls.id),
                    kind: EdgeKind::References,
                    weight: 0.78,
                    line: Some(*line),
                    detail: Cow::Borrowed("static_class_ref"),
                });
                if src_is_test {
                    let cls_is_test = cls.is_test
                        || file_by_id
                            .get(&cls.file_id)
                            .map(|f| f.is_test)
                            .unwrap_or(false);
                    if !cls_is_test {
                        edges.push(ResolvedEdge {
                            src_file_id: *file_id,
                            dst_file_id: cls.file_id,
                            src_symbol_id: src_sym_id,
                            dst_symbol_id: Some(cls.id),
                            kind: EdgeKind::TestOf,
                            weight: 0.90,
                            line: Some(*line),
                            detail: Cow::Borrowed("test_static_class_ref"),
                        });
                    }
                }
            }
        }
    }

        if src_is_test {
            let dst_is_test = dst.is_test
                || file_by_id
                    .get(&dst.file_id)
                    .map(|f| f.is_test)
                    .unwrap_or(false);
            if !dst_is_test {
                edges.push(ResolvedEdge {
                    src_file_id: *file_id,
                    dst_file_id: dst.file_id,
                    src_symbol_id: src_sym_id,
                    dst_symbol_id: Some(dst.id),
                    kind: EdgeKind::TestOf,
                    weight: 0.92,
                    line: Some(*line),
                    detail: Cow::Borrowed("test_call"),
                });
            }
        }
    }
        }
        settle_call(&mut results, &edges[edges_before..]);
        // Guaranteed direct-owner edge for every `@nested` symbol in this file so
        // enclosing components/functions are always reachable at hop 2 even if a
        // reference form wasn't explicitly matched above.
        if let Some(nested_list) = nested_by_file.get(file_id) {
            let existing_pairs: HashSet<(i64, i64)> = edges
                .iter()
                .filter_map(|e| Some((e.src_symbol_id?, e.dst_symbol_id?)))
                .collect();
            for ns in nested_list {
                if let Some((owner_q, _)) = ns.qualified_name().rsplit_once_cc() {
                    if let Some(owner_sym) = sym_by_file_qname.get(&(*file_id, owner_q)) {
                        if !existing_pairs.contains(&(owner_sym.id, ns.id)) {
                            edges.push(ResolvedEdge {
                                src_file_id: *file_id,
                                dst_file_id: *file_id,
                                src_symbol_id: Some(owner_sym.id),
                                dst_symbol_id: Some(ns.id),
                                kind: EdgeKind::References,
                                weight: 0.78,
                                line: Some(ns.start_line),
                                detail: Cow::Borrowed("nested_def"),
                            });
                        }
                    }
                }
            }
        }
        Some(ResolvedFile {
            file_id: *file_id,
            edges: dedup_resolved_edges(edges),
            results: results.into_blob(),
        })
}
