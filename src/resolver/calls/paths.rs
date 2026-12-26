//! Receivers that name a module, a package or an imported object: `pkg.f()`, `crate::a::f()`.

use super::*;

/// Rust: `std::fs::write()`, `crate::images::cleanup()`.
/// The result when the search ends here: `None` leaves the call to the next rules.
pub(super) fn on_rust_path<'a>(
    cx: &Call<'_, 'a>,
    receiver: &Receiver,
    found: &mut Found<'a>,
    barrel_cache: &mut BarrelCache,
) -> Option<CallResult> {
    let &Receiver { recv_raw, recv_tail, is_super_recv, .. } = receiver;
    let &Call { file, ref callee_name, fn_local_binds, .. } = cx;
    let &File { repo, src_file, file_id, file_imp_binds, mod_local_binds, .. } = file;
    let &Repo {
        file_by_id, sym_by_id, syms_by_file_name, path_to_id, stem_to_ids, all_path_segments,
        barrel_star, barrel_named, tsconfig, rust_crates, rust_external_bindings, py_roots,
        declared, php_classes, rust_mod_reexports,
        ..
    } = repo;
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
        // `crate::ops::`, `my_crate::ops::`: a module of the repo, whatever its name.
        let is_own_path = matches!(first_seg, "crate" | "self" | "super")
            || clean_mod_recv.contains("::") && rust_crates.contains_key(first_seg);
        let is_rust_stdlib_mod = !is_own_path && matches!(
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
                .is_some_and(|types| cx.type_here(types).is_some())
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
            let is_module = crate::parser::is_rust_module_path(recv_raw.0);
            let own_module = (is_module && (is_own_path || rust_crates.contains_key(first_seg)))
                .then(|| rust_module_file(src_file, clean_mod_recv, path_to_id, file_by_id, rust_crates, Some(rust_mod_reexports)))
                .flatten()
                .map(|(file, _)| file);
            let inline_dst_fid = if own_module.is_some() {
                own_module
            } else if !clean_mod_recv.contains("::") {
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
    None
}

/// Go: `router.New()` on an imported package.
/// The result when the search ends here: `None` leaves the call to the next rules.
pub(super) fn on_go_package<'a>(
    cx: &Call<'_, 'a>,
    receiver: &Receiver,
    found: &mut Found<'a>,
) -> Option<CallResult> {
    let &Receiver { recv_raw, is_super_recv, .. } = receiver;
    let &Call { file, ref callee_name, fn_local_binds, .. } = cx;
    let &File { repo, src_file, file_id, .. } = file;
    let &Repo { syms_by_file_name, go_pkg_import_bindings, go_external_pkg_bindings, .. } = repo;
    // `http.DefaultClient.Do()` is a value of that package. `x.http.Do()` is a field of `x`.
    let (package, value) = recv_raw.0.split_once('.').map_or((recv_raw.0, None), |(first, rest)| (first, Some(rest)));
    // 2b: Receiver is an imported module/namespace alias (`store.all_files()`, `transaction.atomic()`),
    // OR an imported Go package (`head.Open()`, `router.New()`), OR an imported class/singleton
    if found.resolved.is_empty() && !is_super_recv && src_file.language == Language::Go {
        // Skip calls on Go stdlib / third-party imported packages (`errors.Is`, `filepath.Join`, `time.Duration`)
        // when there is no shadowing local variable with the same name.
        let local_type = fn_local_binds.and_then(|m| m.get(package)).and_then(|types| cx.type_here(types));
        let shadowed_local = local_type.is_some();
        // `labels := labels.New()`: the package before that line.
        let is_method_of_local = local_type.is_some_and(|ty| {
            let class = crate::parser::go_type_leaf(ty);
            repo.syms_by_type_method.contains_key(&(class, callee_name.as_str()))
        });
        if !shadowed_local
            && go_external_pkg_bindings
                .get(file_id)
                .map(|s| s.contains(package))
                .unwrap_or(false)
        {
            return Some(CallResult::Outside);
        }
        if let Some(pkg_fids) = go_pkg_import_bindings
            .get(file_id)
            .and_then(|m| m.get(package))
            .filter(|_| value.is_none() && !is_method_of_local)
        {
            for &dst_fid in pkg_fids {
                if let Some(list) = syms_by_file_name.get(&(dst_fid, callee_name.as_str())) {
                    for dst in list {
                        if dst.exported && dst.kind != SymbolKind::Method {
                            found.resolved.push((*dst, 0.96, "go_imported_pkg_call"));
                        }
                    }
                }
            }
        }
    }
    None
}

/// A receiver that is an imported module, class or object.
pub(super) fn on_imported_name<'a>(
    cx: &Call<'_, 'a>,
    receiver: &Receiver,
    found: &mut Found<'a>,
    barrel_cache: &mut BarrelCache,
) {
    let &Receiver { recv_tail, is_super_recv, .. } = receiver;
    let &Call { file, ref callee_name, .. } = cx;
    let &File { repo, src_file, file_imp_binds, .. } = file;
    let &Repo {
        file_by_id, sym_by_id, syms_by_file_name, escaping_by_file_name, syms_by_type_method,
        class_bases, import_bindings, module_bindings, member_bindings,
        barrel_star, barrel_named, defining_scope, defining_imports, sym_by_file_qname,
        ..
    } = repo;
    let supertypes_by_class = file.supertypes_by_class;
    // Java, Kotlin: a statically imported method or constant is no class. In
    // `transpose.edges()` next to `import static p.Graphs.transpose;`, or in
    // `transpose(g).edges()`, the type comes from the variable or from what the call returns.
    let member_import =
        src_file.language.is_jvm() && !jvm_class_like(recv_tail);
    if found.resolved.is_empty() && !is_super_recv && !member_import {
        if let Some(binds) = file_imp_binds {
            if let Some((dst_fid, orig_name)) = binds.get(recv_tail) {
                // Rust: the type of that name. `LowArgs::default()` of a `#[derive(Default)]` is no
                // `default` of another type in that file.
                let mut rust_type = None;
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
                        rust_type = imp_cls.filter(|_| src_file.language == Language::Rust);
                        if let Some(cls) = imp_cls {
                            for dst in repo.resolve_method_in_base_ids(cls.id, callee_name, |m| cx.takes(m)) {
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
                                    |m| cx.takes(m),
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
                                    |m| cx.takes(m),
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
                    if let Some(class) = rust_type {
                        found.dispatch_class_id = Some(class.id);
                        found.type_is_declared = true;
                    }
                    // `impl<T> Shout for T` gives every type the functions of the trait.
                    let is_in_trait = |s: &ResolverSymbol| {
                        let owner = s.qualified_name().rsplit_once_cc().map(|(owner, _)| owner);
                        owner.and_then(|owner| sym_by_file_qname.get(&(s.file_id, owner))).is_some_and(|o| o.kind == SymbolKind::Trait)
                    };
                    // JS: `Stats.run()` is no function `run` next to the class, unless the file adds it.
                    let is_js_class = src_file.language.is_js()
                        && orig_name.is_some_and(|name| {
                            syms_by_file_name.get(&(dst_fid, name)).is_some_and(|l| l.iter().any(|s| s.kind == SymbolKind::Class))
                        });
                    let (weight, rule) = if is_js_class { (0.5, "unique_global") } else { (0.96, "imported_ns_call") };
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
                            if is_rust_mod_ns && dst.kind == SymbolKind::Method || rust_type.is_some() && !is_in_trait(dst) {
                                continue;
                            }
                            found.resolved.push((*dst, weight, rule));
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
}

/// Swift: `Commands.build()`, `Commands.Tool(..)` and `Commands.Tool.make()` after `import Commands`.
pub(super) fn on_swift_module<'a>(
    cx: &Call<'_, 'a>,
    receiver: &Receiver,
    found: &mut Found<'a>,
    barrel_cache: &mut BarrelCache,
) -> Option<CallResult> {
    let &Call { file, ref callee_name, owner_caller, .. } = cx;
    let &File { repo, src_file, file_id, .. } = file;
    let &Repo { file_by_id, syms_by_name, swift_targets, swift_modules, .. } = repo;
    if src_file.language != Language::Swift || !found.resolved.is_empty() || cx.recv_is_call {
        return None;
    }
    let (name, path) = receiver.recv_raw.0.split_once('.').unwrap_or((receiver.recv_raw.0, ""));
    if name == "_Concurrency" {
        return Some(CallResult::Outside);
    }
    let own = swift_targets.get(file_id).filter(|module| module.2 == name);
    let module = own.or_else(|| swift_modules.get(&(*file_id, name)))?;
    // A variable or a type of that name comes before the module.
    let is_type = |s: &&ResolverSymbol| {
        let outer = s.qualified_name().rsplit_once_cc().map(|(outer, _)| outer);
        repo.is_class_like(s) && file.extension_visible(s) && outer.is_none_or(|outer| owner_caller.starts_with(outer))
    };
    if cx.lookup_recv_bind(name).is_some() || syms_by_name.get(name).into_iter().flatten().copied().any(|s| is_type(&s)) {
        return None;
    }
    let in_module = |s: &&ResolverSymbol| {
        !cx.closed_here(s) && file_by_id.get(&s.file_id).is_some_and(|f| swift_target(&f.path) == *module)
    };
    let of_name = |name: &str| syms_by_name.get(name).into_iter().flatten().copied().filter(in_module);
    if path.is_empty() {
        let members = of_name(callee_name).filter(|s| s.qualified_name() == s.name());
        found.resolved.extend(members.map(|s| (s, 0.95, "swift_module_call")));
        if !found.resolved.is_empty() {
            return None;
        }
        // The module may pass on a name of a module that it imports (`@_exported import`).
        let is_passed_on = |s: &ResolverSymbol| {
            let Some(from) = swift_targets.get(&s.file_id) else { return false };
            let mut imports = swift_targets.iter().filter(|(_, of)| *of == module);
            s.qualified_name() == s.name() && imports.any(|(file, _)| swift_modules.get(&(*file, from.2)) == Some(from))
        };
        let is_open = syms_by_name.get(callee_name.as_str()).into_iter().flatten().any(|s| is_passed_on(s));
        return Some(if is_open { CallResult::OutsideGuess } else { CallResult::Outside });
    }
    let class_name = path.replace('.', "::");
    let last = path.rsplit('.').next().unwrap_or(path);
    let class = of_name(last).find(|s| repo.is_class_like(s) && s.qualified_name() == class_name)?;
    in_class(cx, class, last, TySource::Hierarchy, found, barrel_cache);
    on_enum_case(cx, last, Some(class), found);
    if found.resolved.is_empty() {
        // An extension in a module that the file does not import: the rules by type name find it.
        (found.dispatch_class_id, found.member_missing, found.has_known_external_type) = (None, false, false);
        return None;
    }
    found.type_is_declared = true;
    found.dispatch_type = Some(last.to_string());
    None
}

/// JavaScript: `Menu.Item` after `Menu.Item = MenuItem`.
pub(super) fn on_static_member<'a>(cx: &Call<'_, 'a>, receiver: &Receiver, found: &mut Found<'a>) {
    let &Receiver { recv_tail, is_super_recv, .. } = receiver;
    let &Call { file, ref callee_name, .. } = cx;
    let &File { repo, src_file, file_id, file_imp_binds, .. } = file;
    let &Repo { syms_by_file_name, member_bindings, .. } = repo;
    // 2b-bis: Same-file compound-component / static member alias (`Menu.Item = MenuItem; <Menu.Item />`)
    if found.resolved.is_empty()
        && !is_super_recv
        && !found.is_self_recv_call
        && src_file.language.is_js()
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
}
