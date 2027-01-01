//! Names that are not called: types, properties, functions given as values, Celery tasks.

use super::*;

/// Dedicated path for `@type` references (Rust struct literals, enum/variant patterns,
/// type annotations, GPUI action handlers) -> resolve ONLY against type/const definitions
/// and emit `EdgeKind::References` (never polluting function calls or unresolved_same_name!).
pub(super) fn link_type_ref(cx: &Call, edges: &mut Vec<ResolvedEdge>, results: &mut CallResults) {
    let &Call { file, ref callee_name, ref line, src_sym_id, src_is_test, .. } = cx;
    let &File { repo, src_file, file_id, file_imp_binds, .. } = file;
    let &Repo { file_by_id, syms_by_name, syms_by_file_name, rust_ws, .. } = repo;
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
    // Go: `caddyhttp.Handler` is the one of that package, `Handler` the own one.
    if src_file.language == Language::Go {
        for s in repo.go_types(cx.call_labels, callee_name, *file_id) {
            if s.file_id != *file_id {
                type_hits.push((s, 0.88, "imported_file_type_ref"));
            } else if !s.spans(*line) {
                type_hits.push((s, 0.92, "same_file_type_ref"));
            }
        }
        if type_hits.is_empty() {
            results.set(CallResult::Reference);
            return;
        }
    }
    // Rust: `impl Store for Disk` is a link from `Disk`.
    let implemented = cx.call_labels.and_then(|labels| labels.strip_prefix(crate::parser::RUST_IMPL)).and_then(|class| cx.rust_impl(class));
    let (src_sym_id, kind) = match implemented {
        Some((class, of)) => {
            type_hits.push((of, 0.94, "trait_impl"));
            (Some(class), EdgeKind::Inherits)
        }
        None => (src_sym_id, EdgeKind::References),
    };
    let locals = repo.py_locals.seen_from(&cx.caller_qname, *file_id, callee_name).into_iter();
    type_hits.extend(locals.filter(|s| is_type_sym(s) && Some(s.id) != src_sym_id).map(|s| (s, 0.92, "same_file_type_ref")));
    // 1. Explicit imported symbol binding
    if let Some(binds) = file_imp_binds.filter(|_| type_hits.is_empty()) {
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
                    && !dst.spans(*line)
                {
                    type_hits.push((*dst, 0.92, "same_file_type_ref"));
                }
            }
        }
    }
    // 2b. PHP: a type of the file's own namespace needs no `use`.
    if type_hits.is_empty() && src_file.language == Language::Php {
        if let Some(fid) = cx.file.php_same_namespace_file(callee_name.as_str()) {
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
        if let Some(imps) = cx.file.imports_by_path() {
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
                        && dst.spans(*line))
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
            kind,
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
}

impl<'a> Call<'_, 'a> {
    /// Rust: the type `class` of `impl Trait for class`, and the trait that the call is a use of.
    fn rust_impl(&self, class: &str) -> Option<(i64, &'a ResolverSymbol)> {
        let &File { repo, file_id, file_imports, file_imp_binds, .. } = self.file;
        let of = |id: i64| {
            let above = repo.resolved_bases_by_sym_id.get(&id)?.iter().filter_map(|id| repo.sym_by_id.get(id).copied());
            let named = above.filter(|s| *s.name() == *self.callee_name);
            // Two traits of one name can be for the same type.
            let nearest = named.min_by_key(|s| (s.file_id != *file_id, !file_imports.is_some_and(|files| files.contains(&s.file_id))));
            Some((id, nearest?))
        };
        if let Some(own) = repo.sym_by_file_qname.get(&(*file_id, class)) {
            return of(own.id);
        }
        let (file, name) = file_imp_binds?.get(class)?;
        let imported = repo.syms_by_file_name.get(&(file, name.as_deref().unwrap_or(class)))?.iter().find(|s| repo.is_class_like(s))?;
        of(imported.id)
    }
}

/// Dedicated path for Python `@property` / `@cached_property` and TypeScript `get x()` reads (`@prop:<recv>`)
/// and setter writes (`@prop_set:<recv>`).
/// Emits `EdgeKind::References` (never polluting normal function/method calls).
pub(super) fn link_property_read(
    cx: &Call,
    prop_recv_raw: &str,
    edges: &mut Vec<ResolvedEdge>,
    results: &mut CallResults,
) {
    let &Call { file, ref callee_name, ref line, src_sym_id, src_is_test, owner_caller, .. } = cx;
    let &File { repo, src_file, file_id, file_imports, .. } = file;
    let &Repo {
        file_by_id, syms_by_name, syms_by_file_name, syms_by_type_method,
        class_bases, py_property_ids, py_property_names, py_plain_attr_names,
        ..
    } = repo;
    let supertypes_by_class = file.supertypes_by_class;
    if !py_property_names.contains(callee_name.as_str()) {
        results.set(CallResult::Reference);
        return;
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
                    |_| true,
                ) {
                    if py_property_ids.contains(&dst.id) {
                        prop_hits.push((dst, 0.92, "py_property_inherited_self"));
                    }
                }
            }
        }
    } else {
        let raw_local_bind = cx.lookup_recv_bind(prop_tail);
        if raw_local_bind
            .as_deref()
            .map(|s| s.starts_with("@obj") || s.starts_with("@fn:"))
            .unwrap_or(false)
        {
            results.set(CallResult::Reference);
            return;
        }
        if let Some((type_name, is_guess)) = property_owner(cx, prop_tail, caller_owner.as_deref()) {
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
                    |_| true,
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
                prop_known_external = !is_guess;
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
            if let Some(imps) = cx.file.imports_by_path() {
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
}

/// Setter writes (`@prop_set:<recv>`), as `link_property_read`.
/// The type of `name` in `name.property`, and whether it is a guess.
fn property_owner(cx: &Call, name: &str, owner: Option<&str>) -> Option<(String, bool)> {
    let types = &cx.file.recv_types;
    let named = |found: Option<(&str, TySource)>| found.map(|(ty, src)| (ty.to_string(), src == TySource::Guess));
    let bound = match cx.lookup_recv_bind(name) {
        Some(bound) if bound.starts_with("@ret:") => named(types.ret(owner, &bound[5..])),
        Some(bound) if bound.starts_with("@field:") => named(types.field(owner, &bound[7..])),
        Some(bound) if bound.starts_with(crate::parser::VALUE_PATH) => {
            let found = cx.value_type(&bound[crate::parser::VALUE_PATH.len()..], owner);
            found.map(|(ty, src)| (ty, src != TySource::Hierarchy))
        }
        Some(bound) if bound.starts_with(crate::parser::JS_LIKELY) => Some((bound[crate::parser::JS_LIKELY.len()..].to_string(), true)),
        Some(bound) if bound == "@local" || bound.starts_with("@fn:") => None,
        other => other.map(|ty| (ty.to_string(), false)),
    };
    bound.or_else(|| named(types.field(owner, name))).or_else(|| named(types.ret(owner, name)))
}

pub(super) fn link_property_write(
    cx: &Call,
    set_recv_raw: &str,
    edges: &mut Vec<ResolvedEdge>,
    results: &mut CallResults,
) {
    let &Call { file, ref callee_name, ref line, src_sym_id, src_is_test, owner_caller, .. } = cx;
    let &File { repo, src_file, file_id, file_imports, .. } = file;
    let &Repo {
        file_by_id, syms_by_type_method, class_bases, py_setter_ids,
        py_setter_names,
        ..
    } = repo;
    let supertypes_by_class = file.supertypes_by_class;
    if !py_setter_names.contains(callee_name.as_str()) {
        results.set(CallResult::Reference);
        return;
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
                    |_| true,
                ) {
                    if py_setter_ids.contains(&dst.id) {
                        set_hits.push((dst, 0.92, "py_property_setter_inherited_self"));
                    }
                }
            }
        }
    } else {
        if let Some((type_name, _)) = property_owner(cx, set_tail, caller_owner.as_deref()) {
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
                    |_| true,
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
}

/// Dedicated lexical-only path for TS/JS value references (`setTimeout(useLater, 10)`,
/// `{ value: drainBuffer }`, `providers: [CatsService]`, `this.onEvent`).
/// Emits `EdgeKind::References` at weight 0.78 (< 0.80 cycle gate) and NEVER uses global fallback.
pub(super) fn link_value(
    cx: &Call,
    barrel_cache: &mut BarrelCache,
    edges: &mut Vec<ResolvedEdge>,
    results: &mut CallResults,
) {
    let &Call {
        file, ref caller_qname, ref callee_name, ref line, receiver, src_sym_id, src_is_test,
        owner_caller,
        ..
    } = cx;
    let &File { repo, src_file, file_id, file_imports, file_imp_binds, .. } = file;
    let &Repo {
        file_by_id, sym_by_id, sym_by_file_qname, syms_by_file_name, nested_by_file,
        syms_by_type_method, methods_by_class_id, class_bases,
        field_type_by_owner, barrel_star, barrel_named, ts_external_bindings, py_property_ids,
        ..
    } = repo;
    let supertypes_by_class = file.supertypes_by_class;
    let mut val_hits: Vec<(&ResolverSymbol, f64, &'static str)> = Vec::new();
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
                        |_| true,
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
        } else if let Some(ty) = cx.lookup_recv_bind(val_tail)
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
                    |_| true,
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
        let locals = repo.py_locals.seen_from(caller_qname, *file_id, callee_name);
        match cx.lookup_fn_local(callee_name) {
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
            None if !locals.is_empty() => {
                val_hits.extend(locals.into_iter().filter(|s| !s.spans(*line)).map(|s| (s, 0.78, "ts_value_ref")));
            }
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
                                && !dst.spans(*line)
                            {
                                val_hits.push((*dst, 0.78, "ts_value_ref"));
                            }
                        }
                        if val_hits.len() > 1 && val_hits.iter().any(|(dst, ..)| cx.is_of_nearest_block(dst)) {
                            val_hits.retain(|(dst, ..)| cx.is_of_nearest_block(dst));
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
}

/// Dedicated lexical-only path for Python Celery task invocations (`task.delay(...)`,
/// `task.apply_async(...)`, `task.s(...)`, `task.si(...)`, `tasks_mod.task.delay(...)`).
/// Links strictly to imported or same-file `Function` symbols so regular `.delay()` methods
/// on class instances are unaffected.
pub(super) fn link_task(
    cx: &Call,
    barrel_cache: &mut BarrelCache,
    edges: &mut Vec<ResolvedEdge>,
    results: &mut CallResults,
) {
    let &Call { file, ref callee_name, ref line, receiver, src_sym_id, src_is_test, .. } = cx;
    let &File { repo, file_id, file_imp_binds, .. } = file;
    let &Repo { file_by_id, sym_by_id, syms_by_file_name, barrel_star, barrel_named, .. } = repo;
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
}
