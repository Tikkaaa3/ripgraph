//! Calls without a receiver, and those on a receiver that the language leaves out.

use super::*;

/// What `callee(..)` calls: a local name, an import, a member of the class around the call.
/// The result when the search ends here: `None` leaves the call to the next rules.
pub(super) fn without_receiver<'a>(
    cx: &Call<'_, 'a>,
    found: &mut Found<'a>,
    barrel_cache: &mut BarrelCache,
) -> Option<CallResult> {
    let &Call {
        file, ref caller_qname, ref callee_name, arg_count, call_labels, src_sym, src_sym_id,
        owner_caller, java_anon, rb_self_only,
        ..
    } = cx;
    let &File { repo, src_file, file_id, file_imports, file_imp_binds, ignored_calls, .. } = file;
    let &Repo {
        file_by_id, sym_by_id, sym_by_file_qname, syms_by_name, syms_by_file_name,
        escaping_by_file_name, nested_by_file, syms_by_type_method, methods_by_class_id,
        class_bases, resolved_bases_by_sym_id, field_type_by_owner,
        star_imported_files, barrel_star, barrel_named, ts_external_bindings, go_pkg_files_by_dir,
        go_test_files_by_dir, go_outside_tests, declared, php_functions,
        rust_external_bindings, py_external_bindings, ruby_alias_names, ruby_attrs, swift_targets,
        swift_sigs,
        ..
    } = repo;
    let supertypes_by_class = file.supertypes_by_class;
    if src_file.language == Language::Cpp {
        cx.cpp_own_members(found);
    }
    // Python: a function or class of the function around the call hides every other one.
    let locals = repo.py_locals.seen_from(caller_qname, *file_id, callee_name);
    if !locals.is_empty() {
        let others = locals.iter().filter(|s| Some(s.id) != src_sym_id);
        found.resolved.extend(others.map(|s| (*s, 0.92, "same_file")));
        if found.resolved.is_empty() {
            found.resolved.push((locals[0], 0.95, "recursive"));
        }
        return None;
    }
    if src_file.language == Language::Python {
        if let Some(function) = cx.python_handed_out() {
            found.resolved.push((function, 0.88, "escaping_fn"));
            return None;
        }
    }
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
        return Some(CallResult::Outside);
    }
    if src_file.language == Language::Python
        && py_external_bindings
            .get(file_id)
            .map(|s| s.contains(callee_name.as_str()))
            .unwrap_or(false)
        && file_imp_binds.and_then(|m| m.get(callee_name.as_str())).is_none()
        && !syms_by_file_name.contains_key(&(*file_id, callee_name.as_str()))
        && cx.lookup_local_bind(callee_name).is_none()
    {
        return Some(cx.file.outside(&[callee_name.as_str()]));
    }
    // Destructured local: `(key, from_value)` for `@destr:<key>` (true) / `@param:<key>` (false).
    // Only the property key is ever looked up, never the local name.
    // (key, value-destructured, function the value came from, array element)
    let mut destr_key: Option<(String, bool, Option<String>, bool)> = None;
    // C# local function of the caller's method (or an enclosing one): it shadows every
    // member of that name.
    if src_file.language == Language::CSharp {
        if let Some(target_q) = cx.lookup_local_bind(callee_name).and_then(|t| t.strip_prefix("@fn:")) {
            if let Some(dst) = sym_by_file_qname.get(&(*file_id, target_q)) {
                found.resolved.push(cx.local_function(dst));
            }
        }
    }
    // 0b: In TS/TSX/JS, skip bare calls to external package imports or local parameters/variables
    // (e.g. `new Promise((resolve) => { resolve(1); })`, `<ExternalDialog />`)
    if src_file.language.is_js() {
        if ts_external_bindings
            .get(file_id)
            .map(|s| s.contains(callee_name.as_str()))
            .unwrap_or(false)
            && file_imp_binds.and_then(|m| m.get(callee_name.as_str())).is_none()
            && !syms_by_file_name.contains_key(&(*file_id, callee_name.as_str()))
            && cx.lookup_local_bind(callee_name).is_none()
        {
            return Some(cx.file.outside(&[callee_name.as_str()]));
        }
        // `const toHalfFloat = DataUtils.toHalfFloat;`
        let is_imported_member = |tag: &str| {
            let path = &tag[crate::parser::VALUE_PATH.len()..];
            path.split_once('.').is_some_and(|(on, name)| name == callee_name.as_str() && file_imp_binds.is_some_and(|binds| binds.get(on).is_some()))
        };
        if let Some(local_tag) = cx.lookup_local_bind(callee_name) {
            if let Some(target_q) = local_tag.strip_prefix("@fn:") {
                if let Some(dst) = sym_by_file_qname.get(&(*file_id, target_q)) {
                    found.resolved.push(cx.local_function(dst));
                } else {
                    return Some(CallResult::LocalValue);
                }
            } else if local_tag == "@local"
                || local_tag.starts_with(crate::parser::VALUE_PATH) && cx.is_fn_scope_bound(callee_name) && !is_imported_member(local_tag)
                || local_tag.starts_with(crate::parser::JS_LIKELY)
                || local_tag == crate::parser::TS_PATTERN_LOCAL_TAG
                || local_tag.starts_with("@obj")
            {
                return Some(CallResult::LocalValue);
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
                && cx.is_fn_scope_bound(callee_name)
            {
                // Function-local value annotated `any` / `unknown` (`(handler: any) => handler()`):
                // a parameter or variable of unknown type, never a declaration found by name.
                return Some(CallResult::LocalValue);
            }
        }
    }
    // Java: the calling class or one around it has a method of this name, its own or
    // inherited. An anonymous class (`java_anon`) has those of its supertype as well.
    let java_member_in_scope = || {
        let has = |id: i64| {
            methods_by_class_id.get(&(id, callee_name.as_str())).is_some_and(|l| !l.is_empty())
                || !repo.resolve_method_in_base_ids(id, callee_name, |m| cx.takes(m)).is_empty()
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
    if found.resolved.is_empty()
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
                let mut methods: Vec<&ResolverSymbol> = Vec::new();
                if let Some(class) = class.filter(|_| !java_member_in_scope()) {
                    methods.extend(methods_by_class_id.get(&(class.id, callee_name.as_str())).into_iter().flatten());
                    if methods.is_empty() {
                        methods = repo.resolve_method_in_base_ids(class.id, callee_name, |m| cx.takes(m));
                    }
                }
                methods.retain(|m| arg_count.is_none_or(|k| m.matches_arity(k)));
                found.resolved.extend(methods.into_iter().map(|m| (m, 1.0, "imported_symbol")));
            }
        } else if let Some(binds) = file_imp_binds {
            if let Some((dst_fid, orig_name)) = binds.get(callee_name.as_str()) {
                let target_name = orig_name.as_deref().unwrap_or(callee_name);
                if let Some(list) =
                    syms_by_file_name.get(&(dst_fid, target_name))
                {
                    // `import web.Hash.Companion.sha` is not the `sha` of a `Sum` in the same file.
                    let is_named = |s: &ResolverSymbol| repo.kotlin.level(*file_id, s) == Some(0);
                    let has_named = src_file.language == Language::Kotlin && list.iter().any(|s| is_named(s));
                    for dst in list.iter().filter(|s| !has_named || is_named(s)) {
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
                        if src_file.language.is_js() && matches!(dst.kind, SymbolKind::Interface | SymbolKind::TypeAlias)
                        {
                            continue;
                        }
                        found.resolved.push((*dst, 1.0, "imported_symbol"));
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
        if found.resolved.is_empty() && array {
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
                    found.resolved.push((same[0], 0.88, "same_file"));
                }
            } else if let Some(imps) = cx.file.imports_by_path() {
                let mut hits: Vec<&ResolverSymbol> = Vec::new();
                for dst_fid in imps {
                    hits.extend(closures_in(*dst_fid));
                }
                if !hits.is_empty() && few(&hits) {
                    for dst in hits {
                        found.resolved.push((dst, 0.85, "imported_file"));
                    }
                }
            }
            if found.resolved.is_empty() {
                return Some(CallResult::NotVisible);
            }
        }
        if found.resolved.is_empty() {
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
            // A parameter `{ get }` gets a value from the caller: nothing says that it is the `get` of some object.
            let can_be = |dst: &&ResolverSymbol| from_value || !cx.is_in_js_object(dst);
            let mut esc_same_f: Vec<(i64, &ResolverSymbol)> = escaping_by_file_name
                .get(&(*file_id, key))
                .map(|list| {
                    list.iter().copied().filter(not_own_closure).filter(can_be).map(|d| (*file_id, d)).collect()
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
                found.resolved.push((esc_same.remove(0), 0.88, "same_file"));
            } else if !factory_same.is_empty() {
                for dst in factory_same {
                    found.resolved.push((dst, 0.92, "same_file"));
                }
            } else if !test_nested_same.is_empty() && few(&test_nested_same) {
                // Test-nested helpers sit in `syms_by_file_name`, so the plain
                // same-file tier would give them 0.92; keep that weight.
                for dst in test_nested_same {
                    found.resolved.push((dst, 0.92, "same_file"));
                }
            } else if !ignored_calls.contains(key)
                && !ignored_calls.contains(key.to_ascii_lowercase().as_str())
            {
                if let Some(imps) = cx.file.imports_by_path() {
                    // Escaping closures of imported files first (`{ formatTime: f } = useTimestamp()`
                    // must reach `useTimestamp::formatTime`, not an exported `formatTime` of another
                    // imported file), then exported symbols by key (`{ fetchUser } = api`).
                    let mut imp_hits_f: Vec<(i64, &ResolverSymbol)> = Vec::new();
                    for dst_fid in imps {
                        if let Some(list) = escaping_by_file_name.get(&(*dst_fid, key)) {
                            imp_hits_f.extend(list.iter().copied().filter(can_be).map(|d| (*dst_fid, d)));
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
                    if !imp_hits.is_empty() && few(&imp_hits) {
                        for dst in imp_hits {
                            found.resolved.push((dst, 0.85, "imported_file"));
                        }
                    }
                }
            }
        }
        if found.resolved.is_empty() {
            return Some(CallResult::NotVisible);
        }
    }

    // 1a-ruby: Ruby receiver-less calls inside a class/module method resolve on `self`
    // in order: (1) own class's methods in same file, (2) reopened class across Ruby files,
    // (3) superclass & include/extend/prepend mixins, (4) existing fallback.
    if found.resolved.is_empty() && src_file.language == Language::Ruby {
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
                    found.resolved.push((*dst, 0.95, "recursive"));
                } else {
                    found.resolved.push((*dst, 0.96, "self_method"));
                }
            }
            // The class's own `attr_reader` / `attr_accessor` (`options[:message]`).
            if found.resolved.is_empty() {
                if let Some(dst) = ruby_attrs.get(&(*file_id, candidate_qname.as_str())) {
                    found.resolved.push((*dst, 0.96, "self_attr"));
                }
            }
            // `alias captured_by_block? captured_by_block`: the old method or attribute.
            if found.resolved.is_empty() && ruby_alias_names.contains(callee_name.as_str()) {
                if let Some(old) = field_type_by_owner.get(&(owner_short, format!("@alias:{callee_name}").as_str())) {
                    let old_q = format!("{owner}::{old}");
                    if let Some(dst) = sym_by_file_qname
                        .get(&(*file_id, old_q.as_str()))
                        .or_else(|| ruby_attrs.get(&(*file_id, old_q.as_str())))
                    {
                        if Some(dst.id) != src_sym_id {
                            found.resolved.push((*dst, 0.95, "self_alias"));
                        }
                    }
                }
            }
            if found.resolved.is_empty() {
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
                    if !reopened.is_empty() && few(&reopened) {
                        for dst in reopened {
                            found.resolved.push((dst, 0.95, "split_impl_self_method"));
                        }
                    }
                }
            }
            if found.resolved.is_empty() {
                if let Some(cls) = sym_by_file_qname.get(&(*file_id, owner)) {
                    for dst in repo.resolve_method_in_base_ids(cls.id, callee_name, |m| cx.takes(m)) {
                        found.resolved.push((dst, 0.94, "inherited_self_method"));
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
                        |m| cx.takes(m),
                    ) {
                        found.resolved.push((dst, 0.94, "inherited_self_method"));
                    }
                }
            }
            // An ancestor's `attr_reader` (`config` of `RuboCop::Cop::Base` in a cop).
            if found.resolved.is_empty() {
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
                                    found.resolved.push((*dst, 0.94, "inherited_self_attr"));
                                }
                                next.push(b);
                            }
                        }
                        if !found.resolved.is_empty() || next.is_empty() {
                            break;
                        }
                        level = next;
                    }
                }
            }
        }
    }

    if let Some(anon_ty) = java_anon.filter(|_| found.resolved.is_empty()) {
        let mut hits: Vec<&ResolverSymbol> = Vec::new();
        for cls in syms_by_name.get(anon_ty).into_iter().flatten() {
            if !matches!(cls.kind, SymbolKind::Class | SymbolKind::Interface)
                || file_by_id.get(&cls.file_id).is_none_or(|f| f.language != Language::Java)
            {
                continue;
            }
            let own = methods_by_class_id.get(&(cls.id, callee_name.as_str()));
            let methods: Vec<&ResolverSymbol> = match own {
                Some(l) if !l.is_empty() => l.to_vec(),
                _ => repo.resolve_method_in_base_ids(cls.id, callee_name, |m| cx.takes(m)),
            };
            for m in methods {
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
                found.resolved.push((m, 0.9, "anon_class_method"));
            }
        }
    }

    if rb_self_only && found.resolved.is_empty() {
        return Some(CallResult::NoMember);
    }

    if found.resolved.is_empty() && matches!(src_file.language, Language::Kotlin | Language::Swift) {
        found.resolved = cx.nearest_members();
    }
    if found.resolved.is_empty() && src_file.language == Language::CSharp {
        cx.csharp_members(found);
    }

    // 1b: Same-file symbol (plus Go same-package sibling `.go` files in the same directory)
    if found.resolved.is_empty() {
        if let Some(list) = syms_by_file_name.get(&(*file_id, callee_name.as_str())) {
            // Recursion: a callable calling its own name with no receiver (or matching
            // overload arity in Java/C#/C++). Keep the recursive edge with detail
            // `"recursive"` (excluded from dead-code and cycles) and never fall through
            // to a same-named symbol in another file.
            let mut self_hit: Option<&ResolverSymbol> = None;
            for dst in list {
                if picks_by_arg_count(src_file.language) && !arg_count.map_or(true, |k| dst.matches_arity(k))
                {
                    continue;
                }
                if cx.leaves_out(dst) {
                    continue;
                }
                if Some(dst.id) == src_sym_id {
                    if src_sym.is_some_and(|s| s.kind != SymbolKind::Method)
                        || picks_by_arg_count(src_file.language)
                        || src_file.language == Language::Ruby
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
                        | Language::Php
                ) && dst.kind == SymbolKind::Method
                {
                    continue;
                }
                // Ruby: outside every method `params` is no member of some class of the file. That
                // of the class around it was looked up above.
                if src_file.language == Language::Ruby
                    && owner_caller == "<module>"
                    && dst.kind == SymbolKind::Method
                    && dst.qualified_name().rsplit_once_cc().is_some()
                {
                    continue;
                }
                // C++: only what is no member of a class, which was looked up above.
                if src_file.language == Language::Cpp && !cx.cpp_names_bare(dst) {
                    continue;
                }
                if src_file.language.is_js() && matches!(dst.kind, SymbolKind::Interface | SymbolKind::TypeAlias)
                {
                    continue;
                }
                // C#: only a function outside of all types. The members in scope were looked up above.
                if src_file.language == Language::CSharp && dst.qualified_name() != dst.name() {
                    continue;
                }
                // Kotlin: nor is it a member of another class.
                if src_file.language == Language::Kotlin && dst.kind == SymbolKind::Method && repo.kotlin.level(*file_id, dst).is_none() {
                    continue;
                }
                found.resolved.push((*dst, 0.92, "same_file"));
            }
            if src_file.language.is_js() || src_file.language == Language::Ruby {
                if self_hit.is_some_and(|own| cx.is_of_nearest_block(own)) {
                    found.resolved.clear();
                } else if found.resolved.len() > 1 && found.resolved.iter().any(|(dst, ..)| cx.is_of_nearest_block(dst)) {
                    found.resolved.retain(|(dst, ..)| cx.is_of_nearest_block(dst));
                }
            }
            if let Some(sh) = self_hit {
                if found.resolved.is_empty() {
                    found.resolved.push((sh, 0.95, "recursive"));
                }
            }
        }
        if found.resolved.is_empty()
            && matches!(src_file.language, Language::Java | Language::Cpp)
        {
            if let Some((owner, _)) = owner_caller
                .rsplit_once_cc()
                .or_else(|| owner_caller.rsplit_once('.'))
            {
                if let Some(cls) = sym_by_file_qname.get(&(*file_id, owner)) {
                    for dst in repo.resolve_method_in_base_ids(cls.id, callee_name, |m| cx.takes(m)) {
                        if arg_count.map_or(true, |k| dst.matches_arity(k)) {
                            found.resolved.push((dst, 0.93, "inherited_self_method"));
                        }
                    }
                }
            }
        }
        if found.resolved.is_empty() && src_file.language != Language::Python {
            if let Some(list) = escaping_by_file_name.get(&(*file_id, callee_name.as_str()))
            {
                // `get()` is none in an object: that is `app.get()`.
                let esc_hits: Vec<&ResolverSymbol> = list
                    .iter()
                    .copied()
                    .filter(|dst| Some(dst.id) != src_sym_id && !cx.is_in_js_object(dst))
                    .collect();
                if esc_hits.len() == 1 {
                    found.resolved.push((esc_hits[0], 0.88, "same_file"));
                }
            }
        }
    }
    // PHP: the function that a `use function` names, else the one of the file's own namespace, else
    // the one outside every namespace.
    if found.resolved.is_empty() && src_file.language == Language::Php {
        let functions = |ns, name| cx.php_functions_of(ns, name);
        let own = declared.get(file_id).map(|n| &**n);
        let imported = php_functions.get(file_id).into_iter().flatten().find(|(local, ..)| **local == **callee_name);
        let mut hits = match imported {
            Some((_, ns, name)) => functions((!ns.is_empty()).then_some(ns), name),
            None => functions(own, callee_name),
        };
        if hits.is_empty() && imported.is_some() {
            return Some(CallResult::Outside);
        }
        if hits.is_empty() && own.is_some() {
            hits = functions(None, callee_name);
        }
        if !few(&hits) {
            return Some(CallResult::Capped);
        }
        found.resolved.extend(hits.into_iter().filter(|s| Some(s.id) != src_sym_id).map(|s| (s, 0.9, "php_function")));
    }
    if found.resolved.is_empty() && src_file.language == Language::Go {
        let src_dir = src_file
            .path
            .rsplit_once('/')
            .map(|(d, _)| d)
            .unwrap_or("");
        let tests = go_test_files_by_dir.get(src_dir).filter(|_| src_file.is_test);
        let is_outside = go_outside_tests.contains(file_id);
        for own_package in [true, false] {
            // `package a_test` sees nothing of `package a`, but `import . "a"` may bring it.
            if !own_package && (!is_outside || !found.resolved.is_empty()) {
                break;
            }
            for &sib_fid in go_pkg_files_by_dir.get(src_dir).into_iter().chain(tests).flatten() {
                if sib_fid == *file_id || (go_outside_tests.contains(&sib_fid) == is_outside) != own_package {
                    continue;
                }
                if let Some(list) = syms_by_file_name.get(&(sib_fid, callee_name.as_str())) {
                    for dst in list {
                        if Some(dst.id) != src_sym_id {
                            found.resolved.push((*dst, 0.92, "go_same_package"));
                        }
                    }
                }
            }
        }
    }

    // 1c: Wildcard/file-level imported symbol
    // In Python, `import rich` or `from rich.console import Console` does NOT bring
    // `rich.print` or `Console.print` into bare local scope — ONLY explicit `from mod import *`
    // (`star_imported_files`) does! Rust: `use crate::prelude::*` also brings what the prelude
    // has by `pub use`.
    if found.resolved.is_empty() && matches!(src_file.language, Language::Python | Language::Rust) {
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
            if !star_hits.is_empty() && few(&star_hits) {
                for dst in star_hits {
                    found.resolved.push((dst, 0.85, "imported_file"));
                }
            }
        }
    }
    if found.resolved.is_empty()
        && src_file.language != Language::Python
        // In C and C++ a header that the file sees declares it: no guess by a common name.
        && (src_file.language.is_c()
            || !ignored_calls.contains(callee_name.as_str())
                && !ignored_calls.contains(callee_name.to_ascii_lowercase().as_str()))
    {
        // A C++ header can include nothing and have a source file for what it declares.
        let no_files = Vec::new();
        let is_cpp = src_file.language == Language::Cpp;
        if let Some(imps) = cx.file.imports_by_path().or(is_cpp.then_some(&no_files)) {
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
                        if src_file.language.is_js() && matches!(
                            dst.kind,
                            SymbolKind::Interface | SymbolKind::TypeAlias
                        ) {
                            continue;
                        }
                        // In Java, C# and Kotlin the one with other parameters is not the one meant. C++
                        // picks among its overloads below.
                        if src_file.language != Language::Cpp && !cx.takes(dst) {
                            continue;
                        }
                        imp_hits.push(*dst);
                    }
                }
            }
            if src_file.language == Language::Kotlin {
                // Nor does one of Kotlin, unless the member itself is imported. An extension is called on something.
                imp_hits.retain(|s| !s.is_kt_ext() && (s.kind != SymbolKind::Method || repo.kotlin.level(*file_id, s).is_some()));
            }
            // A bare C++ call never means a member of a class that is not around it.
            if src_file.language == Language::Cpp {
                imp_hits = cx.cpp_visible();
                cx.cpp_overloads(&mut imp_hits);
            }
            if imp_hits.is_empty() && src_file.language != Language::Python {
                for dst_fid in imps {
                    if let Some(list) =
                        escaping_by_file_name.get(&(*dst_fid, callee_name.as_str()))
                    {
                        imp_hits.extend(list.iter().copied().filter(|dst| !cx.is_in_js_object(dst)));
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
            if !imp_hits.is_empty() && few(&imp_hits) {
                // ES-module visibility gate (counted above, filtered here: removal only).
                // When every hit is gated, stop: falling through to the global tier
                // could add an edge to a different same-named symbol.
                // JS: no import has this name alone, so two files that have it are two guesses.
                let is_sure = !src_file.language.is_js() || imp_hits.iter().all(|s| s.file_id == imp_hits[0].file_id);
                let (weight, rule) = if is_sure { (0.85, "imported_file") } else { (0.6, "overload_ambiguous") };
                for dst in imp_hits {
                    if !repo.invisible_to_ts_caller(src_file, dst) {
                        found.resolved.push((dst, weight, rule));
                    }
                }
                if found.resolved.is_empty() {
                    return Some(CallResult::NotVisible);
                }
            }
        }
    }

    // 1d: Cross-stack Tauri IPC bridge (`invoke("submit_item")` in TS/JS -> `src-tauri/.../lib.rs:submit_item`)
    if found.resolved.is_empty()
        && src_file.language.is_js()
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
                    found.resolved.push((dst, 0.95, "tauri_ipc"));
                }
            }
        }
    }
    None
}

/// Ruby: calls on `self` in a class body.
pub(super) fn ruby_class_body_self<'a>(cx: &Call<'_, 'a>, found: &mut Found<'a>) {
    let &Call { file, ref caller_qname, ref callee_name, ref line, receiver, .. } = cx;
    let &File { repo, src_file, file_id, .. } = file;
    let &Repo {
        sym_by_id, sym_by_file_qname, resolved_bases_by_sym_id, ruby_attrs, ruby_classes_by_file,
        ..
    } = repo;
    // Ruby class body (`class Sub < Base; self.command_name = :sub`): the caller is the file
    // and `self` is the innermost class at the line; its own and its ancestors' methods
    // and attributes (`class << self; attr_accessor :command_name`) are in scope.
    if found.resolved.is_empty()
        && src_file.language == Language::Ruby
        && caller_qname == "<module>"
        && receiver.as_deref().is_none_or(|r| r.trim() == "self")
    {
        let cls = ruby_classes_by_file
            .get(file_id)
            .and_then(|v| v.iter().filter(|c| c.spans(*line)).max_by_key(|c| c.start_line));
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
                        found.resolved.push((*dst, if depth == 0 { 0.96 } else { 0.94 }, "class_body_self"));
                    }
                    for &b in resolved_bases_by_sym_id.get(id).into_iter().flatten() {
                        if seen.insert(b) {
                            next.push(b);
                        }
                    }
                }
                if !found.resolved.is_empty() || next.is_empty() {
                    break;
                }
                level = next;
            }
        }
    }
}

/// Python: a call of an object whose class has `__call__`.
pub(super) fn python_callable_instance<'a>(
    cx: &Call<'_, 'a>,
    found: &mut Found<'a>,
    barrel_cache: &mut BarrelCache,
) {
    let &Call { file, ref caller_qname, ref callee_name, receiver, owner_caller, .. } = cx;
    let &File { repo, src_file, file_id, file_imports, file_imp_binds, ref recv_types, .. } = file;
    let &Repo {
        file_by_id, sym_by_id, sym_by_file_qname, syms_by_file_name, syms_by_type_method,
        methods_by_class_id, class_bases, field_type_by_owner,
        field_owner_conflicts, field_types_by_name, barrel_star, barrel_named,
        ..
    } = repo;
    let supertypes_by_class = file.supertypes_by_class;
    // Python callable-instance invocation (`highlighter(text)`, `self.highlighter(title)`, `c(4)`,
    // closure `highlighter(...)`, local copy `h = self.h; h(...)`, module-level `top = Marker(); top(5)`):
    // when calling a variable or attribute whose inferred type is a class with `__call__`
    // (directly or inherited), link directly to that class's `__call__` method!
    // Note: also run when Priority 1b only matched a module-level `SymbolKind::Constant` singleton
    // (e.g. `top = Marker()` under `if __name__ == "__main__":`).
    let only_const_matches = !found.resolved.is_empty()
        && found.resolved
            .iter()
            .all(|(s, _, _)| s.kind == SymbolKind::Constant);
    if src_file.language == Language::Python && (found.resolved.is_empty() || only_const_matches) {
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
                .map(|(ty, _)| ty.to_string())
        };
        // A field typed on the caller's class, its ancestors, or once in the file and imports.
        let scoped_field_ty = |fname: &str| -> Option<String> {
            recv_types
                .field(caller_owner_short.as_deref(), fname)
                .filter(|(_, src)| *src != TySource::Guess)
                .map(|(t, _)| t.to_string())
        };

        let inferred_callable_ty: Option<String> = if receiver.is_none() {
            let raw_bind = cx.lookup_local_bind(callee_name);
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
                let r_ty = cx.lookup_local_bind(rtail).filter(|s| !s.starts_with('@'));
                r_ty.and_then(|o| lookup_owner_field_ty(o, callee_name))
            }
        } else {
            None
        };

        if let Some(mut ty_name) = inferred_callable_ty {
            if let Some(aliased) = cx.lookup_local_bind(&ty_name) {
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
                found.dispatch_type = Some(clean_ty.clone());
                let mut lex_cls: Option<&ResolverSymbol> = None;
                if caller_qname != "<module>" {
                    let fn_cls_qname = format!("{}::{}", caller_qname, clean_ty);
                    if let Some(c) = sym_by_file_qname.get(&(*file_id, fn_cls_qname.as_str())) {
                        if repo.is_class_like(c) {
                            lex_cls = Some(*c);
                        }
                    }
                }
                if lex_cls.is_none() {
                    if let Some(list) = syms_by_file_name.get(&(*file_id, clean_ty.as_str())) {
                        if let Some(c) = list
                            .iter()
                            .copied()
                            .find(|s| repo.is_class_like(s) && s.qualified_name() == clean_ty)
                            .or_else(|| list.iter().copied().find(|s| repo.is_class_like(s)))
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
                                if repo.is_class_like(c) {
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
                    found.dispatch_class_id = Some(cls.id);
                    if let Some(mlist) =
                        methods_by_class_id.get(&(cls.id, "__call__"))
                    {
                        for dst in mlist {
                            call_targets.push((*dst, 0.94, reason_label));
                        }
                    }
                    if call_targets.is_empty() {
                        for dst in repo.resolve_method_in_base_ids(cls.id, "__call__", |_| true) {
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
                            |_| true,
                        ) {
                            call_targets.push((dst, 0.88, reason_label));
                        }
                    }
                }
                if !call_targets.is_empty() {
                    found.resolved.extend(call_targets);
                }
            }
        }
    }
}

/// Kotlin: extension functions, and members of the objects that DSL lambdas run on.
pub(super) fn kotlin_extensions<'a>(
    cx: &Call<'_, 'a>,
    kt_last_resolved: &HashMap<&str, Vec<i64>>,
    found: &mut Found<'a>,
) -> Option<CallResult> {
    let &Call {
        file, ref callee_name, receiver, src_sym_id, src_is_test, owner_caller,
        kt_infix, kt_lambdas,
        ..
    } = cx;
    let &File { repo, src_file, file_id, .. } = file;
    let &Repo {
        file_by_id, syms_by_name,
        free_fn_return_types_by_name, kotlin_lambda_recv, kotlin_lambda_recv_by_file, library_types,
        ..
    } = repo;
    let supertypes_by_class = file.supertypes_by_class;
    let known_class_names = file.known_class_names;
    if src_file.language != Language::Kotlin || found.resolved.is_empty() && syms_by_name.get(callee_name.as_str()).is_none() {
        return None;
    }
    // Kotlin: receivers of the enclosing DSL lambdas (`param("x") { get { } }`: `Route`)
    // and their supertypes.
    // The receiver types of the enclosing DSL lambdas with their supertypes: all of them, and
    // those of the innermost lambda alone (Kotlin looks there first).
    let mut lam_types: Vec<&str> = Vec::new();
    let mut inner_types: Vec<&str> = Vec::new();
    let mut inner_own: Vec<&str> = Vec::new();
    // `configure: C.() -> Unit` of the function that is called: another `install` may say what `C` is, or not.
    let mut inner_is_open = false;
    let own_this = kt_lambdas.into_iter().flat_map(lambdas_from).filter(|(lambda, _)| !cx.kotlin_runs_on_nothing(lambda));
    for (level, (c, around)) in own_this.enumerate() {
        // `pipe.apply { .. }`
        let on_value = Some(c).filter(|c| c.contains('/')).and_then(|c| cx.kotlin_runs_on(c, around, cx.kotlin_owner(), 0));
        if let Some(ty) = on_value.and_then(|ty| known_class_names.get(short_class(&ty)).copied()) {
            lam_types.push(ty);
            if level == 0 {
                inner_own.push(ty);
            }
            continue;
        }
        let c = c.rsplit('/').next().unwrap_or(c);
        // Those of the functions the enclosing call resolved to; all same-named ones when it
        // did not resolve or they declare none.
        let mut own: Vec<&str> = Vec::new();
        let mut is_open = false;
        for fid in kt_last_resolved.get(c).into_iter().flatten() {
            is_open |= repo.kotlin_lambda_fns.get(c).into_iter().flatten().any(|f| f.file == *fid && f.runs_on == "?");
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
            inner_is_open = is_open && own.is_empty();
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
    if src_file.language == Language::Kotlin && receiver.is_none() && !kt_infix && !found.resolved.is_empty() {
        let related = |o: &str| owner_caller.split("::").any(|seg| seg == o) || lam_types.contains(&o);
        found.resolved.retain(|(d, _, _)| {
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
    if found.resolved.is_empty() && src_file.language == Language::Kotlin {
        let hint = found.dispatch_type.as_deref().map(|t| t.split('<').next().unwrap_or(t).trim());
        // A receiver naming a top-level property (`ByteArrayPool.useInstance { }`) has the
        // property's declared type.
        let val_ty = receiver
            .as_deref()
            .filter(|r| !r.is_empty() && r.chars().all(|c| c.is_alphanumeric() || c == '_') && !hint.is_some_and(|t| known_class_names.contains(t)))
            .and_then(|r| {
                let mut tys = free_fn_return_types_by_name
                    .get(r)?
                    .iter()
                    .filter(|(fid, _)| cx.file.kotlin_fn_visible(*fid, r))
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
                members.extend(cx.kotlin_members_of(t).into_iter().filter(|s| !inner_is_open || cx.file.extension_visible(s)));
                if !members.is_empty() {
                    break;
                }
            }
            cx.kotlin_closest(&mut members, |s| s);
            if members.len() == 1 {
                found.resolved.push((members[0], 0.8, "kotlin_lambda_member"));
            } else if few(&members) {
                for dst in members {
                    found.resolved.push((dst, 0.7, "kotlin_lambda_member"));
                }
            } else {
                // No extension of another type is meant.
                return Some(CallResult::Capped);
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
                    && !cx.closed_here(s)
                    && cx.file.kotlin_fn_visible(s.file_id, callee_name.as_str())
                    && file_by_id.get(&s.file_id).is_some_and(|f| f.language == Language::Kotlin)
                    && cx.fits_args(s)
            });
        fn owner(s: &ResolverSymbol) -> Option<&str> {
            (s.kind == SymbolKind::Method)
                .then(|| s.qualified_name().rsplit_once_cc().map(|(o, _)| o.rsplit_cc().next().unwrap_or(o)))
                .flatten()
        }
        fn ext_ty(s: &ResolverSymbol) -> Option<&str> {
            owner(s).filter(|_| !s.is_kt_builtin_ext())
        }
        let generic = |t: &str| t.len() == 1 && t.starts_with(|c: char| c.is_ascii_uppercase());
        // `ByteArrayInputStream(bytes).readByteString(2)` with a `fun InputStream.readByteString(..)`: how two
        // types of a library are related is not known, but the name says it here.
        let library = hint_types.first().copied().filter(|_| !hint_is_repo);
        // `actual typealias Closeable = java.io.Closeable`
        let is_alias = |s: &&ResolverSymbol| s.kind == SymbolKind::TypeAlias && s.is_kt_actual();
        let is_of_repo = |e: &str, s: &ResolverSymbol| {
            known_class_names.contains(e)
                && !library_types.library_names.contains(&(s.file_id, e))
                && !syms_by_name.get(e).into_iter().flatten().any(is_alias)
        };
        let is_open = |t: &str| !matches!(t, "ByteArray" | "CharArray" | "IntArray" | "LongArray" | "Array" | "Regex" | "StringBuilder");
        // The file imports the extension by its name, or is in its package.
        let is_named = |s: &ResolverSymbol| repo.kotlin.level_of(*file_id, s.file_id, callee_name.as_str()).is_some_and(|level| level < 2);
        let may_have = library.is_some_and(|t| is_open(t) && !crate::parser::is_kotlin_basic_type(t));
        let is_below = |e: &str, s: &ResolverSymbol| {
            library.is_some_and(|t| (t.ends_with(e) || may_have && is_named(s)) && !is_of_repo(e, s))
        };
        let is_element = receiver.as_deref() == Some(crate::parser::ELEMENT_RECEIVER);
        let mut hits: Vec<&ResolverSymbol> = if !found.resolved.is_empty() || is_element {
            Vec::new()
        } else {
            all.into_iter()
                .flatten()
                .copied()
                .filter(|s| {
                    s.is_kt_ext()
                        && Some(s.id) != src_sym_id
                        && file_by_id.get(&s.file_id).is_some_and(|f| f.language == Language::Kotlin)
                        && match (hint, ext_ty(s)) {
                            (None, _) => true,
                            (Some(_), None) => !hint_is_repo,
                            (Some(_), Some(e)) => {
                                generic(e) || e == "Any" || hint_types.contains(&e) || is_below(e, s) || (hint_is_repo && !known_class_names.contains(e))
                            }
                        }
                        && cx.fits_args(s)
                })
                .collect()
        };
        if may_have {
            let says = |s: &ResolverSymbol| ext_ty(s).is_none_or(|e| e == "Any" || generic(e) || hint_types.iter().any(|t| t.ends_with(e)));
            if hits.iter().any(|s| says(s)) {
                hits.retain(|s| says(s));
            } else if hits.iter().any(|s| ext_ty(s) != ext_ty(hits[0])) {
                hits.clear();
            }
        }
        // Those of the innermost lambda come first.
        let around = [&inner_types, &lam_types].into_iter().find(|types| hits.iter().any(|s| ext_ty(s).is_some_and(|e| types.contains(&e))));
        if let Some(types) = around {
            hits.retain(|s| ext_ty(s).is_some_and(|e| types.contains(&e)));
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
            .filter(|s| cx.file.extension_visible(s))
            .collect();
        // An extension from another package is callable only through an import.
        let mut hits = visible;
        if hits.len() > 1 && !src_is_test {
            hits.retain(|d| !d.is_test && !file_by_id.get(&d.file_id).is_some_and(|f| f.is_test));
        }
        // Extensions of different types while the receiver's type is unknown
        // (`x.buffer()` on `Source` or `Sink`): any pick is a guess, so none is linked. Nor when the arguments fit those
        // of one type: `x.get("a")` can be the member of a library.
        if hint.is_none() && !hits.is_empty() && !hits.iter().any(|s| ext_ty(s).is_some_and(|e| lam_types.contains(&e))) {
            // A builtin-type extension (`fun Int.f()`) is a `Function` without its type.
            let first = owner(hits[0]);
            let is_other = |s: &&&ResolverSymbol| s.is_kt_ext() && Some(s.id) != src_sym_id && (src_is_test || !s.is_test);
            let takes_as_many = |s: &&&ResolverSymbol| cx.arg_count.is_none_or(|k| s.matches_arity(k)) && cx.file.extension_visible(s);
            let mut like_it = all.into_iter().flatten().filter(is_other).filter(takes_as_many);
            if like_it.any(|s| owner(s) != first) || hits.len() > 1 && hits.iter().any(|s| s.kind == SymbolKind::Function) {
                hits.clear();
            }
        }
        // An infix call on a builtin type (`b and 0xff`): the left operand's type is unknown
        // and the standard library defines the same operators for the other types.
        if kt_infix
            && matches!(
                callee_name.as_str(),
                "and" | "or" | "xor" | "shl" | "shr" | "ushr" | "to" | "until" | "downTo" | "step" | "union"
                    | "intersect" | "subtract" | "zip" | "matches"
            )
            && hits.iter().any(|s| {
                s.kind == SymbolKind::Function
                    || s.is_kt_builtin_ext()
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
        if hits.is_empty() && found.resolved.is_empty() && library.is_some_and(is_open) {
            // The type may be below that of an extension: no proof that the call leaves the repo.
            let is_seen = |s: &&ResolverSymbol| s.is_kt_ext() && cx.file.extension_visible(s) && cx.fits_args(s);
            let others: Vec<&ResolverSymbol> = all.into_iter().flatten().copied().filter(|s| ext_ty(s).is_some_and(|e| !is_of_repo(e, s)) && is_seen(s)).collect();
            found.external_type_unproven |= !others.is_empty();
            // Nothing else in the repo has the name.
            if may_have && others.len() == 1 && all.is_some_and(|all| all.len() == 1) && !file.ignored_calls.contains(callee_name.as_str()) {
                found.resolved.push((others[0], 0.5, "unique_global"));
            }
        }
        cx.kotlin_closest(&mut hits, |s| s);
        if hits.len() == 1 {
            found.resolved.push((hits[0], 0.7, "kotlin_ext"));
        } else if few(&hits) {
            // What the lambda runs on is not clear when they are of different types.
            let is_one_type = hits.iter().all(|s| owner(s) == owner(hits[0]));
            let rule = if is_one_type { "kotlin_ext" } else { "overload_ambiguous" };
            found.resolved.extend(hits.into_iter().map(|dst| (dst, 0.6, rule)));
        }
        // `install(CallId) { generate { .. } }`: the lambda runs on what the plugin says, and only one class that the
        // file has in reach has the member.
        if found.resolved.is_empty() && !plain_fn && !file.ignored_calls.contains(callee_name.as_str()) && cx.is_in_unknown_lambda() {
            let is_open = |s: &&ResolverSymbol| s.kind == SymbolKind::Method && s.exported && !s.is_kt_ext() && Some(s.id) != src_sym_id;
            let is_kotlin = |s: &&ResolverSymbol| file_by_id.get(&s.file_id).is_some_and(|f| f.language == Language::Kotlin && (src_is_test || !f.is_test));
            let mut members: Vec<&ResolverSymbol> = all.into_iter().flatten().copied().filter(|s| is_open(s) && cx.fits_args(s)).collect();
            members.retain(|s| is_kotlin(s) && cx.file.extension_visible(s));
            // Those of this file come first, then those of the files it imports.
            let is_imported = |s: &ResolverSymbol| cx.file.imports_by_path().is_some_and(|files| files.contains(&s.file_id));
            let nearest = members.iter().map(|s| if s.file_id == *file_id { 0 } else { 2 - u8::from(is_imported(s)) }).min();
            members.retain(|s| nearest == Some(if s.file_id == *file_id { 0 } else { 2 - u8::from(is_imported(s)) }));
            cx.kotlin_closest(&mut members, |s| s);
            let has_extension = || all.into_iter().flatten().any(|s| s.is_kt_ext() && cx.fits_args(s) && cx.file.extension_visible(s));
            // The client and the server have a `CallIdConfig`.
            let is_one_name = members.iter().all(|s| owner(s) == owner(members[0]));
            if is_one_name && few(&members) && !has_extension() {
                found.resolved.extend(members.into_iter().map(|dst| (dst, 0.6, "kotlin_lambda_guess")));
            }
        }
    }

    // Several candidates of a bare call in DSL lambdas: those of the lambdas' receivers.
    if found.resolved.len() > 1 && !lam_types.is_empty() {
        let owner_of = |d: &ResolverSymbol| -> bool {
            d.qualified_name()
                .rsplit_once_cc()
                .is_some_and(|(o, _)| lam_types.contains(&o.rsplit_cc().next().unwrap_or(o)))
        };
        if found.resolved.iter().any(|(d, _, _)| owner_of(d)) {
            found.resolved.retain(|(d, _, _)| owner_of(d));
        }
    }
    None
}

impl<'a> Call<'_, 'a> {
    /// The link to the local function that the name means here.
    fn local_function(&self, function: &'a ResolverSymbol) -> (&'a ResolverSymbol, f64, &'static str) {
        if Some(function.id) == self.src_sym_id { (function, 0.95, "recursive") } else { (function, 0.96, "local_fn") }
    }

    /// The function that another one gives, called by its name: `check = self.checker()`, then
    /// `check(1)`. Also in a test that gets it from the fixture `make`, a method that returns its `make`.
    pub(super) fn python_handed_out(&self) -> Option<&'a ResolverSymbol> {
        let &File { repo, file_id, .. } = self.file;
        let given = self.lookup_local_bind(&self.callee_name).map(|ty| ty.strip_prefix(crate::parser::RETURNED).unwrap_or(ty));
        let maker = given.map_or(self.callee_name.as_str(), |ty| ty.strip_suffix("()").unwrap_or(ty).rsplit(['.', ':']).next().unwrap_or(ty));
        let mut found = Vec::new();
        for file in [*file_id].iter().chain(self.file.imports_by_path().into_iter().flatten().filter(|_| given.is_some())) {
            found.extend(repo.escaping_by_file_name.get(&(*file, self.callee_name.as_str())).into_iter().flatten().filter(|function| {
                let around = function.qualified_name().rsplit_once_cc().map_or("", |(around, _)| around);
                around.rsplit_cc().next() == Some(maker) && (given.is_some() || around.len() > maker.len())
            }));
        }
        found.dedup_by_key(|function: &mut &ResolverSymbol| function.id);
        (found.len() == 1).then(|| found[0])
    }

    /// The PHP functions of that name in a namespace, or outside every namespace.
    fn php_functions_of(&self, namespace: Option<&str>, name: &str) -> Vec<&'a ResolverSymbol> {
        let &Repo { syms_by_name, file_by_id, declared, .. } = self.file.repo;
        let of_name = syms_by_name.get(name).into_iter().flatten().copied();
        of_name
            .filter(|s| s.kind == SymbolKind::Function && s.qualified_name() == name)
            .filter(|s| file_by_id.get(&s.file_id).is_some_and(|f| f.language == Language::Php))
            .filter(|s| declared.get(&s.file_id).map(|n| &**n) == namespace)
            .collect()
    }

    /// PHP `\A\f()`: the function of exactly that namespace.
    pub(super) fn php_function_of(&self, namespace: &str, found: &mut Found<'a>) -> Option<CallResult> {
        let hits = self.php_functions_of((!namespace.is_empty()).then_some(namespace), &self.callee_name);
        if hits.is_empty() {
            return Some(CallResult::Outside);
        }
        if !few(&hits) {
            return Some(CallResult::Capped);
        }
        let rule = |s: &ResolverSymbol| if Some(s.id) == self.src_sym_id { "recursive" } else { "php_function" };
        found.resolved.extend(hits.into_iter().map(|s| (s, 0.95, rule(s))));
        None
    }

    /// C#: a member of the caller's class, its own or inherited, else of a class around that one.
    fn csharp_members(&self, found: &mut Found<'a>) {
        let &Call { file, ref callee_name, src_sym_id, owner_caller, .. } = self;
        let &File { repo, file_id, .. } = file;
        let mut scope = owner_caller;
        // A property is no caller of its own: there it is the class.
        while found.resolved.is_empty() && !scope.is_empty() {
            let class = repo.class_at(*file_id, scope, self.line).filter(|s| repo.is_class_like(s));
            scope = scope.rsplit_once_cc().map_or("", |(around, _)| around);
            let Some(class) = class else { continue };
            let own = repo.methods_by_class_id.get(&(class.id, callee_name.as_str())).into_iter().flatten();
            found.resolved.extend(own.copied().filter(|m| self.takes(m)).map(|m| {
                (m, 0.96, if Some(m.id) == src_sym_id { "recursive" } else { "self_method" })
            }));
            if found.resolved.is_empty() {
                let inherited = repo.resolve_method_in_base_ids(class.id, callee_name, |m| self.takes(m));
                found.resolved.extend(inherited.into_iter().map(|m| (m, 0.94, "inherited_self_method")));
            }
            found.dispatch_class_id = Some(class.id).filter(|_| !found.resolved.is_empty());
        }
    }

    /// Kotlin and Swift: what a bare name is before anything else in the file can be meant. A
    /// member of the caller's type, its own or inherited, then one of the types around it, then a
    /// function of the file. An overload that the arguments do not fit is none of these.
    fn nearest_members(&self) -> Vec<(&'a ResolverSymbol, f64, &'static str)> {
        let &Call { file, ref callee_name, call_labels, src_sym_id, owner_caller, .. } = self;
        let &File { repo, src_file, file_id, .. } = file;
        let &Repo { file_by_id, sym_by_file_qname, syms_by_file_name, syms_by_type_method, swift_sigs, .. } = repo;
        let fits = |s: &ResolverSymbol| match (src_file.language, call_labels) {
            (Language::Swift, Some(call)) => {
                swift_sigs.get(&s.id).is_none_or(|sig| crate::swift_args::fit_cost(sig, call).is_some())
            }
            (Language::Swift, None) => true,
            _ => self.fits_args(s),
        };
        // `println()`: nothing in the repo has the name.
        if repo.syms_by_name.get(callee_name.as_str()).is_none() {
            return Vec::new();
        }
        let in_lambda = self.kotlin_members_in_lambda();
        if !in_lambda.is_empty() {
            return in_lambda.into_iter().map(|s| (s, 0.93, "kotlin_lambda_member")).collect();
        }
        let in_file = syms_by_file_name.get(&(*file_id, callee_name.as_str()));
        let mut class_around = self.kotlin_class_around();
        let mut scope = if owner_caller == "<module>" { class_around.take().unwrap_or(owner_caller) } else { owner_caller };
        loop {
            let mut own: Vec<_> = in_file
                .into_iter()
                .flatten()
                .copied()
                .filter(|s| s.qualified_name().rsplit_once_cc().map_or("", |(owner, _)| owner) == scope && fits(s))
                .map(|s| (s, 0.95, if Some(s.id) == src_sym_id { "recursive" } else { "same_file" }))
                .collect();
            self.kotlin_closest(&mut own, |(s, ..)| s);
            if !own.is_empty() || scope.is_empty() {
                return own;
            }
            let short = scope.rsplit_cc().next().unwrap_or(scope);
            let class = sym_by_file_qname.get(&(*file_id, scope)).copied();
            // `fun Page.show()` in a file that has no `Page`.
            let elsewhere_class = || Some(short).filter(|_| src_file.language == Language::Kotlin).and_then(|name| self.kotlin_class_with_bases(name));
            let any_class = class.or_else(elsewhere_class);
            // An extension of the type, or the type itself, in another file.
            let mut elsewhere: Vec<&ResolverSymbol> = syms_by_type_method
                .get(&(short, callee_name.as_str()))
                .into_iter()
                .flatten()
                .copied()
                .filter(|s| s.file_id != *file_id && fits(s))
                .filter(|s| class.is_none() || s.qualified_name().rsplit_once_cc().is_some_and(|(owner, _)| owner == scope))
                .filter(|s| file.extension_visible(s))
                .filter(|s| file_by_id.get(&s.file_id).is_some_and(|f| languages_compatible(src_file.language, f.language)))
                .collect();
            self.kotlin_closest(&mut elsewhere, |s| s);
            if class.is_some() || elsewhere.iter().all(|s| s.is_kt_ext()) {
                let inherited = any_class.map_or(Vec::new(), |class| repo.resolve_method_in_base_ids(class.id, callee_name, &fits));
                let inherited: Vec<_> =
                    inherited.into_iter().filter(|s| fits(s)).map(|s| (s, 0.93, "inherited_self_method")).collect();
                if !inherited.is_empty() {
                    return inherited;
                }
            }
            if !elsewhere.is_empty() && few(&elsewhere) {
                return elsewhere.into_iter().map(|s| (s, 0.94, "split_impl_self_method")).collect();
            }
            let of_bases = match any_class {
                Some(class) if src_file.language == Language::Kotlin => self.kotlin_extensions_of_bases(class),
                _ => Vec::new(),
            };
            if !of_bases.is_empty() {
                return of_bases.into_iter().map(|s| (s, 0.93, "inherited_self_method")).collect();
            }
            scope = scope.rsplit_once_cc().map(|(around, _)| around).or_else(|| class_around.take()).unwrap_or("");
        }
    }
}
