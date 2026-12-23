//! Calls on a receiver: `x.m()`, `T::m()`, `pkg.f()`.

use super::*;

/// What `recv.callee(..)` calls: a module, a package, a type or an object of a known type.
/// The result when the search ends here: `None` leaves the call to the next rules.
pub(super) fn on_receiver<'a>(
    cx: &Call<'_, 'a>,
    recv_raw: StrRef,
    found: &mut Found<'a>,
    barrel_cache: &mut BarrelCache,
) -> Option<CallResult> {
    let &Call {
        file, ref caller_qname, ref callee_name, ref closure_ty, arg_count, call_labels,
        src_sym_id, src_is_test, owner_caller, fn_local_binds, recv_is_call, recv_fn_call,
        anon_super,
        ..
    } = cx;
    let &File {
        repo, src_file, file_id, file_imports, file_imp_binds, mod_local_binds, ref recv_types,
        ignored_calls,
        ..
    } = file;
    let &Repo {
        file_by_id, sym_by_id, sym_by_file_qname, syms_by_name, syms_by_file_name,
        escaping_by_file_name, syms_by_type_method, methods_by_class_id, path_to_id, stem_to_ids,
        all_path_segments, known_class_names, supertypes_by_class, class_bases,
        resolved_bases_by_sym_id, resolved_subs_by_sym_id, library_types, field_type_by_owner,
        fn_return_type_by_owner, fn_return_owner_conflicts, free_fn_return_types_by_name,
        star_imported_files, import_bindings, module_bindings, member_bindings, barrel_star,
        barrel_named, tsconfig, ts_external_bindings, go_pkg_import_bindings,
        go_external_pkg_bindings, rust_ws, rust_crates, rust_external_bindings, py_roots,
        py_external_bindings, declared, csharp_ext_methods, csharp_ext_by_name, php_classes,
        swift_targets, swift_sigs, defining_scope, defining_imports,
        ..
    } = repo;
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
                found.resolved.push((writer, 0.94, "ruby_writer"));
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
        found.is_self_recv_call = true;
        // Kotlin's `this` may be the receiver of a lambda.
        found.type_is_declared = src_file.language != Language::Kotlin;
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
            found.dispatch_type = Some(owner_short.to_string());
            let self_cls = sym_by_file_qname
                .get(&(*file_id, owner))
                .copied()
                .filter(|s| repo.is_class_like(s));
            if let Some(cls) = self_cls {
                found.dispatch_class_id = Some(cls.id);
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
                            found.resolved.push((*dst, 0.96, "self_method"));
                        }
                    }
                }
            }
            if found.resolved.is_empty() {
                if let Some(dst) = sym_by_file_qname.get(&(*file_id, candidate_qname_colon.as_str()))
                    .or_else(|| sym_by_file_qname.get(&(*file_id, candidate_qname_dot.as_str())))
                {
                    found.resolved.push((*dst, 0.96, "self_method"));
                }
            }
            if found.resolved.is_empty() {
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
                                cx.file.extension_visible(s.file_id)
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
                                found.resolved.push((**dst, 0.95, "split_impl_self_method"));
                            }
                        }
                    }
                }
                if found.resolved.is_empty() {
                    if let Some(cls) = self_cls {
                        for dst in repo.resolve_method_in_base_ids(cls.id, callee_name) {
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
                        ) {
                            found.resolved.push((dst, 0.94, "inherited_self_method"));
                        }
                    }
                }
            }
        } else if let Some(list) = syms_by_file_name.get(&(*file_id, callee_name.as_str())) {
            // Only fall back to same-file match when caller has NO enclosing class
            for dst in list {
                if Some(dst.id) != src_sym_id {
                    found.resolved.push((*dst, 0.90, "same_file_self"));
                }
            }
        }
    } else if is_super_recv {
        if let Some((owner, _)) = owner_caller
            .rsplit_once_cc()
            .or_else(|| owner_caller.rsplit_once('.'))
        {
            if let Some(cls) = sym_by_file_qname.get(&(*file_id, owner)) {
                for dst in repo.resolve_method_in_base_ids(cls.id, callee_name) {
                    found.resolved.push((dst, 0.95, "super_method"));
                }
                found.super_of = Some(cls.id);
            }
            if found.resolved.is_empty() {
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
                    found.resolved.push((dst, 0.95, "super_method"));
                }
            }
        }
    }

    // Only the base has the method, never something of that name elsewhere.
    found.has_known_external_type |= anon_super == Some("");

    // 2a-ter: Python unresolved / external module guard (`from unknown_pkg import schema; schema.int_schema()`):
    // when the receiver before the dot is an imported module/symbol whose target file could not be resolved
    // in the repo, leave the call unresolved instead of letting it fall through to Priority 2d/5 and match
    // an unrelated same-named function or method!
    if found.resolved.is_empty()
        && !is_super_recv
        && !found.is_self_recv_call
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
            || cx.lookup_local_bind(first_seg).is_some()
            || cx.lookup_local_bind(recv_tail).is_some();
        if is_py_ext && !has_local_shadow {
            return Some(cx.file.outside(&[first_seg, recv_tail]));
        }
    }
    if found.resolved.is_empty()
        && !is_super_recv
        && !found.is_self_recv_call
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
            || cx.lookup_recv_bind(first_seg).is_some()
            || cx.lookup_recv_bind(recv_tail).is_some();
        if is_ts_ext && !has_local_shadow {
            return Some(cx.file.outside(&[first_seg, recv_tail]));
        }
    }

    // 2a-bis: Rust external / stdlib module guard (`std::fs::remove_file`, `fs::remove_file`,
    // `core::mem::take`, `alloc::...`, or any external `use` recorded in `rust_external_bindings`)
    // + inline `::`-qualified local module calls (`crate::images::cleanup()`, `other_crate::mod::fn()`).
    if found.resolved.is_empty() && !is_super_recv && src_file.language == Language::Rust {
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
            return Some(CallResult::Outside);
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
                                found.resolved.push((*dst, 0.98, "rust_inline_mod_call"));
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
                                    found.resolved.push((*dst, 0.98, "rust_inline_mod_call"));
                                }
                            }
                        }
                        if found.resolved.is_empty() {
                            if let Some(dst) = sym_by_id
                                .get(&real_sid)
                                .copied()
                                .filter(|s| s.kind != SymbolKind::Method)
                            {
                                found.resolved.push((dst, 0.98, "rust_inline_mod_call"));
                            }
                        }
                    }
                    if found.resolved.is_empty() {
                        if let Some(list) =
                            syms_by_file_name.get(&(dst_fid, callee_name.as_str()))
                        {
                            for dst in list {
                                if dst.kind != SymbolKind::Method {
                                    found.resolved.push((*dst, 0.97, "rust_inline_mod_call"));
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
    if found.resolved.is_empty() && !is_super_recv && src_file.language == Language::Go {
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
            return Some(CallResult::Outside);
        }
        if let Some(pkg_fids) = go_pkg_import_bindings
            .get(file_id)
            .and_then(|m| m.get(recv_tail))
        {
            for &dst_fid in pkg_fids {
                if let Some(list) = syms_by_file_name.get(&(dst_fid, callee_name.as_str())) {
                    for dst in list {
                        if dst.exported {
                            found.resolved.push((*dst, 0.96, "go_imported_pkg_call"));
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
    if found.resolved.is_empty() && !is_super_recv && !member_import {
        if let Some(binds) = file_imp_binds {
            if let Some((dst_fid, orig_name)) = binds.get(recv_tail) {
                if let Some(orig) = orig_name {
                    // Imported type/class alias -> `Type::callee_name` inside dst_fid
                    if let Some(list) =
                        syms_by_type_method.get(&(orig, callee_name.as_str()))
                    {
                        for dst in list.iter().filter(|s| s.file_id == dst_fid) {
                            found.resolved.push((*dst, 0.98, "imported_type_method"));
                        }
                    }
                    // Inherited method on an imported subclass (`ModelProviderID(x).to_string()` ->
                    // `GenericProviderID::to_string`) via resolved base class IDs / supertypes!
                    if found.resolved.is_empty() {
                        let imp_cls = syms_by_file_name
                            .get(&(dst_fid, orig))
                            .and_then(|l| l.iter().copied().find(|s| repo.is_class_like(s)))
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
                                .filter(|s| repo.is_class_like(s))
                            });
                        if let Some(cls) = imp_cls {
                            for dst in repo.resolve_method_in_base_ids(cls.id, callee_name) {
                                found.resolved.push((dst, 0.94, "imported_type_inherited_method"));
                            }
                            if found.resolved.is_empty() {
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
                                    found.resolved.push((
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
                    if found.resolved.is_empty() {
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
                                        found.resolved.push((*dst, 0.98, "compound_member_call"));
                                    }
                                }
                            }
                            if found.resolved.is_empty() {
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
                                                found.resolved.push((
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
                                            found.resolved.push((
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
                    if found.resolved.is_empty() {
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
                                        found.resolved.push((*dst, 0.97, "imported_singleton_method"));
                                    }
                                } else if list.len() <= 3 {
                                    for dst in list {
                                        found.resolved.push((*dst, 0.92, "imported_singleton_method"));
                                    }
                                }
                            }
                            if found.resolved.is_empty() {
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
                                    found.resolved.push((dst, 0.92, "imported_singleton_inherited"));
                                }
                            }
                        }
                    }
                }
                // A Java file is no namespace: what class `C` and its supertypes lack is not
                // a method of another class in `C`'s file.
                if found.resolved.is_empty() && src_file.language != Language::Java {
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
                            found.resolved.push((*dst, 0.96, "imported_ns_call"));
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
                                found.resolved.push((*dst, 0.96, "imported_ns_barrel"));
                            }
                        }
                    }
                    if found.resolved.is_empty() {
                        if let Some(list) =
                            escaping_by_file_name.get(&(dst_fid, callee_name.as_str()))
                        {
                            for dst in list {
                                found.resolved.push((*dst, 0.92, "imported_ns_call"));
                            }
                        }
                    }
                }
            }
        }
    }

    // 2b-bis: Same-file compound-component / static member alias (`Menu.Item = MenuItem; <Menu.Item />`)
    if found.resolved.is_empty()
        && !is_super_recv
        && !found.is_self_recv_call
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
                        found.resolved.push((*dst, 0.96, "compound_member_call"));
                    }
                }
            }
            if found.resolved.is_empty() {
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
                                found.resolved.push((*dst, 0.96, "compound_member_call"));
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
    if found.resolved.is_empty() {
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
        let raw_local_bind = if recv_is_call { None } else { cx.lookup_recv_bind(recv_tail) };
        let rust_untyped_local = src_file.language == Language::Rust
            && !recv_raw.contains('.')
            && raw_local_bind.as_deref().is_some_and(|b| b == "@local" || b.starts_with("@chain:"));
        found.recv_member_root = raw_local_bind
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
                        found.resolved.push((*dst, 0.96, "local_object_method"));
                    }
                }
                if found.resolved.is_empty() {
                    found.has_known_external_type = true;
                    found.local_object = true;
                }
            } else if obj_tag.starts_with("@fn:") {
                found.has_known_external_type = true;
                found.local_object = true;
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
            let mut cur_ty: Option<(String, TySource)> = cx.lookup_recv_bind(first)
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
                            .or_else(|| cx.file.only_class_named(ct_short));
                        if let Some(ret) = class.and_then(|c| cx.file.inherited_return(c, m)) {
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
                                    repo.is_class_like(c)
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
        let inferred_type: Option<(String, TySource)> = if found.has_known_external_type
            || is_super_recv
            || !found.resolved.is_empty()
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
                                && (src_file.language == Language::Php || src_file.language == Language::Rust)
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
                    found.type_from_receiver.set(named.is_some());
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
                            let mut types = v.iter().filter(|s| repo.is_class_like(s) || s.kind == SymbolKind::Interface).peekable();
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
                found.has_known_external_type = true;
                found.external_type_is_guess = *src == TySource::Guess;
                found.external_type_unproven = found.external_type_is_guess;
            }
            !library
        });
        if let Some((type_name, ty_src)) = inferred_type {
            let java_outer =
                type_name.rsplit_once_cc().map(|(o, _)| o).filter(|_| src_file.language == Language::Java);
            found.type_is_declared = ty_src == TySource::Hierarchy;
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
            found.dispatch_type = Some(clean_type.clone());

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
                        repo.is_class_like(c) && file_by_id.get(&c.file_id).is_some_and(|f| {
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
                    if repo.is_class_like(c) {
                        lex_cls = Some(*c);
                    }
                }
            }
            if lex_cls.is_none() {
                if let Some(list) = syms_by_file_name.get(&(*file_id, clean_type.as_str())) {
                    let same_cls: Vec<&ResolverSymbol> = list
                        .iter()
                        .copied()
                        .filter(|s| repo.is_class_like(s))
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
                            if repo.is_class_like(c) {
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
                                if repo.is_class_like(c) && !hits.iter().any(|h| h.id == c.id) {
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
                        repo.is_class_like(s) && s.qualified_name() == s.name() && !path_of(s).is_empty()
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
                found.dispatch_class_id = Some(cls.id);
                if let Some(mlist) =
                    methods_by_class_id.get(&(cls.id, callee_name.as_str()))
                {
                    let matched: Vec<&ResolverSymbol> = mlist
                        .iter()
                        .copied()
                        .filter(|dst| {
                            !cx.closed_here(dst)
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
                        found.has_known_external_type = true;
                        if let Some(i) = cx.java_pick(&matched) {
                            found.resolved.push((matched[i], 0.94, "typed_recv_scoped"));
                        } else {
                            found.java_own_overloads = true;
                            if matched.len() <= 3 {
                                found.java_overloads = matched;
                            }
                        }
                    } else {
                        for dst in matched {
                            found.resolved.push((dst, 0.96, "typed_recv_scoped"));
                        }
                    }
                }
                // Allow split-file `impl Type` / Go package / C++ header+source / C# partial / Ruby / Kotlin / Swift extension methods
                if found.resolved.is_empty()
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
                                cx.file.extension_visible(s.file_id)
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
                                found.resolved.push((*dst, 0.94, "typed_recv_scoped"));
                            }
                        }
                    }
                }
                // Walk ONLY this exact class's resolved base `sym_id`s (never another file's `Model`!)
                if found.resolved.is_empty() && !found.java_own_overloads {
                    for dst in repo.resolve_method_in_base_ids(cls.id, callee_name) {
                        found.resolved.push((dst, 0.92, "typed_recv_inherited"));
                    }
                }
                // For TypeScript/JS interfaces (`private readonly routesResolver: Resolver`),
                // interfaces don't have concrete `method_definition` bodies: dispatch to
                // implementing classes (`RoutesResolver implements Resolver`) via `resolved_subs_by_sym_id`!
                // Not for a Java static method (`IOIterator.adapt(it)`): no implementation
                // inherits it.
                let java_static = !found.java_overloads.is_empty() && found.java_overloads.iter().all(|m| m.is_static());
                if found.resolved.is_empty() && cls.kind == SymbolKind::Interface && !java_static {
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
                            found.resolved.push((dst, 0.86, "interface_impl_method"));
                        }
                    }
                }
                // Rust: a method the type does not declare itself is a default method of a
                // trait, and the language only allows the call when that trait is in scope:
                // imported by name, or declared in this file or a glob-imported one.
                if found.resolved.is_empty() && src_file.language == Language::Rust {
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
                        found.resolved.push((*only, 0.92, "typed_recv_inherited"));
                    }
                }
                // The class has the member but the rules above could not pick it, or a library base
                // may have it: the search ends here. A class without the member is only half known
                // (another variable of that name has the type, or the parser does not see the
                // member), so the rules by name still run and their links are guesses.
                if found.resolved.is_empty() && ty_src != TySource::Guess {
                    found.member_missing = true;
                    found.has_known_external_type |= repo.library_below.contains(&cls.id)
                        || repo.has_member(cls.id, callee_name.as_str(), src_file.language);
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
                            found.resolved.push((*dst, 0.96, "typed_recv_scoped"));
                        }
                    } else if java_same_pkg.len() == 1 {
                        found.resolved.push((java_same_pkg[0], 0.96, "typed_recv_scoped"));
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
                                found.resolved.push((**dst, 0.88, "typed_recv_global"));
                            }
                        } else if all_list.len() <= 3 && src_file.language != Language::Rust {
                            for dst in all_list {
                                found.resolved.push((*dst, 0.88, "typed_recv_global"));
                            }
                        }
                    }
                }
                // Also traverse embedded structs / superclasses (`s.BaseMethod()`, `child.inherited()`)
                if found.resolved.is_empty() {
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
                        found.resolved.push((dst, 0.92, "typed_recv_inherited"));
                    }
                }
            }
            // Q3.4: C# extension methods (`static R M(this TargetType x, ...)`) on `clean_type`
            // or any of its base classes / implemented interfaces.
            if found.resolved.is_empty()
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
                                        && !found.resolved.iter().any(|(r, _, _)| r.id == dst.id)
                                    {
                                        found.resolved.push((*dst, 0.90, "csharp_ext_method"));
                                        found.has_known_external_type = false;
                                    }
                                }
                            }
                        }
                    }
                    if !found.resolved.is_empty() {
                        break;
                    }
                }
            }
            // Kotlin: an extension function is in scope only in its package or through an
            // import. One reached through the receiver's type from elsewhere is another
            // package's same-named extension (`HttpMessage.contentLength()` in a file that
            // imports only `ApplicationRequest.contentLength()`).
            // A guessed receiver type that only reached such extensions was a wrong guess.
            if src_file.language == Language::Kotlin && !found.resolved.is_empty() {
                found.resolved.retain(|(d, _, _)| {
                    !d.is_kt_ext()
                        || cx.file.extension_visible(d.file_id)
                        || cx.file.kotlin_fn_visible(d.file_id, callee_name.as_str())
                });
                if found.resolved.is_empty() {
                    found.has_known_external_type = false;
                    if ty_src == TySource::Guess {
                        found.dispatch_type = None;
                    }
                }
            }
            // If the receiver has a known UpperCamelCase type that does NOT exist in this repo
            // (e.g. `self._pool = httpcore.ConnectionPool(...)`, `Generator`, `Vec`, `Context`),
            // never fall through to untyped Priority 2d or Priority 5 and match an unrelated repo method!
            // A guessed external type blocks them too, except in PHP, where a closure
            // parameter or chain typed by name only is often the wrong class.
            if found.resolved.is_empty()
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
                found.external_type_is_guess = !found.has_known_external_type
                    && ty_src == TySource::Guess
                    && matches!(
                        src_file.language,
                        Language::Rust | Language::Java | Language::Kotlin
                    );
                found.external_type_unproven = !found.has_known_external_type
                    && (ty_src == TySource::Guess
                        || !names_library_type(src_file.language, &clean_type, found.type_from_receiver.get()));
                found.has_known_external_type = true;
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
                found.resolved.retain(|(d, _, _)| d.is_kt_ext());
                found.java_overloads.clear();
                if found.resolved.is_empty() {
                    found.has_known_external_type = true;
                    found.external_type_is_guess = false;
                    found.external_type_unproven = false;
                    found.dispatch_class_id = None;
                }
            }
            // TS/JS: the receiver's type is imported from an external package
            // (`import { Worker } from 'node:worker_threads'; new Worker(..).on(..)`), even if the
            // repo has its own symbols of that name.
            if found.resolved.is_empty()
                && matches!(
                    src_file.language,
                    Language::TypeScript | Language::Tsx | Language::JavaScript
                )
                && ts_external_bindings
                    .get(file_id)
                    .is_some_and(|s| s.contains(clean_type.as_str()))
                && file_imp_binds.and_then(|m| m.get(clean_type.as_str())).is_none()
            {
                found.has_known_external_type = true;
                found.external_type_is_guess = false;
                found.external_type_unproven = cx.file.outside(&[clean_type.as_str()]) != CallResult::Outside;
            }
        }
    }
    if found.resolved.is_empty() && !found.java_overloads.is_empty() {
        for dst in found.java_overloads.drain(..) {
            found.resolved.push((dst, 0.80, "overload_ambiguous"));
        }
    }
    // Swift: a call on a library type (`[1, 2].uniquing()`, `String(x).snakeCased()`)
    // reaches a method the repo adds in an extension of a library type or protocol
    // (`extension Sequence`). Link it when exactly one such method fits the labels.
    if found.resolved.is_empty()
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
                found.resolved.push(hits[0]);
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
    if found.resolved.is_empty()
        && !is_super_recv
        && !found.is_self_recv_call
        && !recv_tail_is_type
        && !found.has_known_external_type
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
                found.resolved.push((same_file_methods[0], 0.85, "same_file_method"));
            }
        }
        if found.resolved.is_empty() {
            if let Some(list) = escaping_by_file_name.get(&(*file_id, callee_name.as_str()))
            {
                let esc_hits: Vec<&ResolverSymbol> = list
                    .iter()
                    .copied()
                    .filter(|dst| Some(dst.id) != src_sym_id)
                    .collect();
                if esc_hits.len() == 1 {
                    found.resolved.push((esc_hits[0], 0.85, "same_file_method"));
                }
            }
        }
    }
    if found.resolved.is_empty()
        && !is_super_recv
        && !found.is_self_recv_call
        && !recv_tail_is_type
        && !found.has_known_external_type
        && !is_generic_ctor_or_stdlib
    {
        if let Some(imps) = cx.file.imports_by_path() {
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
            if let Some(root) = found.recv_member_root.as_deref() {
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
                found.resolved.push((imp_hits[0], 0.72, "imported_file_method"));
            } else if imp_hits.len() == 2 {
                for dst in imp_hits {
                    found.resolved.push((dst, 0.65, "imported_file_method_multi"));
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
    let cs_recv_ty_hint = found.dispatch_type
        .as_deref()
        .or_else(|| cs_recv_is_repo_type.then_some(recv));
    // An instance method that takes other arguments does not hide an extension method
    // (`item.HasImage(type)` next to `BaseItem.HasImage(type, index)`).
    let cs_arity_miss = src_file.language == Language::CSharp
        && !found.resolved.is_empty()
        && arg_count.is_some_and(|k| {
            found.resolved.iter().all(|(d, _, why)| {
                !d.matches_arity(if *why == "csharp_ext_method" { k.saturating_add(1) } else { k })
            })
        });
    if cs_arity_miss {
        found.resolved.clear();
    }
    if found.resolved.is_empty()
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
                found.resolved.push((hits[0], 0.75, "csharp_ext_untyped"));
            } else if hits.len() <= 3 {
                for dst in hits {
                    found.resolved.push((dst, 0.65, "csharp_ext_untyped"));
                }
            }
        }
    }
    None
}
