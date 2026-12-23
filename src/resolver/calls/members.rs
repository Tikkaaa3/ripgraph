//! Calls by name, on a receiver or without one.

use super::*;

/// A call by name, on a receiver or without one: `x.m()`, `T::m()`, `m()`.
pub(super) fn link_call<'c, 'a>(
    cx: &Call<'c, 'a>,
    kt_last_resolved: &mut HashMap<&'c str, Vec<i64>>,
    barrel_cache: &mut BarrelCache,
    edges: &mut Vec<ResolvedEdge>,
    results: &mut CallResults,
) {
    let &Call {
        file, ref caller_qname, ref callee_name, ref line, ref closure_ty, receiver, arg_count,
        call_labels, src_sym, src_sym_id, src_is_test, owner_caller, fn_local_binds, recv_is_call,
        recv_new_obj, recv_fn_call, kt_infix, kt_lambdas, java_anon, rb_self_only, anon_super,
        ..
    } = cx;
    let &File {
        repo, src_file, file_id, file_imports, file_imp_binds, mod_local_binds, ref recv_types,
        ignored_calls,
        ..
    } = file;
    let &Repo {
        file_by_id, sym_by_id, sym_by_file_qname, syms_by_name, syms_by_file_name,
        escaping_by_file_name, nested_by_file, syms_by_type_method, methods_by_class_id,
        path_to_id, stem_to_ids, all_path_segments, known_class_names, nested_name_counts,
        supertypes_by_class, subclasses_by_base, class_bases, resolved_bases_by_sym_id,
        resolved_subs_by_sym_id, library_types, library_below, field_type_by_owner,
        field_owner_conflicts, field_types_by_name, fn_return_type_by_owner,
        fn_return_owner_conflicts, free_fn_return_types_by_name, imported_files,
        star_imported_files, import_bindings, module_bindings, member_bindings, unsure_bindings,
        barrel_star, barrel_named, tsconfig, ts_external_bindings, go_pkg_import_bindings,
        go_external_pkg_bindings, go_pkg_files_by_dir, rust_ws, rust_crates,
        rust_external_bindings, py_roots, py_external_bindings, java_overload_params,
        kotlin_package, kotlin_lambda_recv, kotlin_lambda_recv_by_file, declared,
        csharp_ext_methods, csharp_ext_by_name, php_classes, ruby_alias_names, ruby_attrs,
        ruby_classes_by_file, swift_targets, swift_sigs, defining_scope, defining_imports,
        ..
    } = repo;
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
                    .filter(|s| repo.is_class_like(s));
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
                                    resolved.push((**dst, 0.95, "split_impl_self_method"));
                                }
                            }
                        }
                    }
                    if resolved.is_empty() {
                        if let Some(cls) = self_cls {
                            for dst in repo.resolve_method_in_base_ids(cls.id, callee_name) {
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
                    for dst in repo.resolve_method_in_base_ids(cls.id, callee_name) {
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
                || cx.lookup_local_bind(first_seg).is_some()
                || cx.lookup_local_bind(recv_tail).is_some();
            if is_py_ext && !has_local_shadow {
                results.set(outside(&[first_seg, recv_tail]));
                return;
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
                || cx.lookup_recv_bind(first_seg).is_some()
                || cx.lookup_recv_bind(recv_tail).is_some();
            if is_ts_ext && !has_local_shadow {
                results.set(outside(&[first_seg, recv_tail]));
                return;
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
                return;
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
                return;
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
            let raw_local_bind = if recv_is_call { None } else { cx.lookup_recv_bind(recv_tail) };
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
                    dispatch_class_id = Some(cls.id);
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
                                    resolved.push((*dst, 0.94, "typed_recv_scoped"));
                                }
                            }
                        }
                    }
                    // Walk ONLY this exact class's resolved base `sym_id`s (never another file's `Model`!)
                    if resolved.is_empty() && !java_own_overloads {
                        for dst in repo.resolve_method_in_base_ids(cls.id, callee_name) {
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
                            || cx.file.extension_visible(d.file_id)
                            || cx.file.kotlin_fn_visible(d.file_id, callee_name.as_str())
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
            return;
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
            results.set(outside(&[callee_name.as_str()]));
            return;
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
                && cx.lookup_local_bind(callee_name).is_none()
            {
                results.set(outside(&[callee_name.as_str()]));
                return;
            }
            if let Some(local_tag) = cx.lookup_local_bind(callee_name) {
                if let Some(target_q) = local_tag.strip_prefix("@fn:") {
                    if let Some(dst) = sym_by_file_qname.get(&(*file_id, target_q)) {
                        if Some(dst.id) != src_sym_id {
                            resolved.push((*dst, 0.96, "local_fn"));
                        } else {
                            results.set(CallResult::Linked);
                            return;
                        }
                    } else {
                        results.set(CallResult::LocalValue);
                        return;
                    }
                } else if local_tag == "@local"
                    || local_tag == crate::parser::TS_PATTERN_LOCAL_TAG
                    || local_tag.starts_with("@obj")
                {
                    results.set(CallResult::LocalValue);
                    return;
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
                    results.set(CallResult::LocalValue);
                    return;
                }
            }
        }
        // Java: the calling class or one around it has a method of this name, its own or
        // inherited. An anonymous class (`java_anon`) has those of its supertype as well.
        let java_member_in_scope = || {
            let has = |id: i64| {
                methods_by_class_id.get(&(id, callee_name.as_str())).is_some_and(|l| !l.is_empty())
                    || !repo.resolve_method_in_base_ids(id, callee_name).is_empty()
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
                            found = repo.resolve_method_in_base_ids(class.id, callee_name);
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
                } else if let Some(imps) = cx.file.imports_by_path() {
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
                    return;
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
                    if let Some(imps) = cx.file.imports_by_path() {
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
                return;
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
                        for dst in repo.resolve_method_in_base_ids(cls.id, callee_name) {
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
                    _ => repo.resolve_method_in_base_ids(cls.id, callee_name),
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
            return;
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
                        for dst in repo.resolve_method_in_base_ids(cls.id, callee_name) {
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
                                    cx.file.extension_visible(s.file_id)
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
            if let Some(imps) = cx.file.imports_by_path() {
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
                        return;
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
                dispatch_type = Some(clean_ty.clone());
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
                    dispatch_class_id = Some(cls.id);
                    if let Some(mlist) =
                        methods_by_class_id.get(&(cls.id, "__call__"))
                    {
                        for dst in mlist {
                            call_targets.push((*dst, 0.94, reason_label));
                        }
                    }
                    if call_targets.is_empty() {
                        for dst in repo.resolve_method_in_base_ids(cls.id, "__call__") {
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
                    && !cx.closed_here(s)
                    && arg_count.is_none_or(|k| s.matches_arity(k))
                    && cx.file.kotlin_fn_visible(s.file_id, callee_name.as_str())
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
            .filter(|s| cx.file.extension_visible(s.file_id) || cx.file.kotlin_fn_visible(s.file_id, callee_name.as_str()))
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
    resolved.retain(|(dst, _, _)| !cx.closed_here(dst));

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
                && !cx.file.kotlin_fn_visible(d.file_id, d.name())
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
                    && !cx.closed_here(s)
                    && arg_count.is_none_or(|k| s.matches_arity(k))
                    && cx.file.kotlin_fn_visible(s.file_id, s.name())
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
    resolved.retain(|(dst, _, _)| !cx.closed_here(dst));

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
                                && repo.is_class_like(o)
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
        kt_last_resolved.insert(callee_name.as_str(), fids);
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
