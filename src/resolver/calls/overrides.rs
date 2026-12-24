//! From the declarations a call names to those it can reach.

use super::*;

/// The overrides in subclasses that a call of a base method can reach.
pub(super) fn add_overrides<'a>(cx: &Call<'_, 'a>, found: &mut Found<'a>) {
    let &Call { file, src_sym_id, src_is_test, anon_super, .. } = cx;
    let &File { repo, src_file, .. } = file;
    let &Repo {
        file_by_id, syms_by_type_method, methods_by_class_id, subclasses_by_base,
        resolved_subs_by_sym_id, java_overload_params, cpp_class_of, sym_by_file_qname,
        ..
    } = repo;
    // Polymorphic dispatch: when a call resolves to a base-class method (e.g.
    // `transport.handle_request(...)` -> `BaseTransport::handle_request`), also link to
    // subclass overrides (`MockTransport::handle_request`, `WSGITransport::handle_request`, ...)
    // at weight 0.78 (< 0.80 cycle gate so cycles stays cycle-free while impact/dead see overrides).
    if !found.resolved.is_empty() {
        // Java: a subclass method with other parameter types is another overload.
        let other_overload = |base: &ResolverSymbol, sub: &ResolverSymbol| {
            let params = |m: &ResolverSymbol| java_overload_params.get(&m.id);
            src_file.language == Language::Java
                && matches!((params(base), params(sub)), (Some(b), Some(s)) if !b.may_override(s))
        };
        let mut poly_overrides: Vec<&ResolverSymbol> = Vec::new();
        let mut existing_ids: HashSet<i64> = found.resolved.iter().map(|(s, _, _)| s.id).collect();
        for (dst, _w, reason) in &found.resolved {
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
            // C++: the name of a class in a namespace is not the one a subclass gives.
            let owner_id = || {
                let inside = || sym_by_file_qname.get(&(dst.file_id, base_owner)).map(|class| class.id);
                cpp_class_of.get(&dst.id).copied().flatten().or_else(inside)
            };
            let by_owner = src_file.language.is_c() && found.dispatch_type.is_none();
            let root = found.dispatch_class_id.or_else(|| by_owner.then(owner_id).flatten());
            if let Some(root_cls_id) = root {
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
                let root_type = found.dispatch_type.as_deref().unwrap_or(base_owner);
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
                let paths: Vec<&str> = found_for_base.iter().map(|m| repo.path_of(m)).collect();
                prefer_caller_tree(&mut found_for_base, &src_file.path, &paths);
            }
            found.overrides_left_out |= found_for_base.len() > 10;
            if !found_for_base.is_empty() && found_for_base.len() <= 10 {
                for ov in found_for_base {
                    if existing_ids.insert(ov.id) {
                        poly_overrides.push(ov);
                    }
                }
            }
        }
        for ov in poly_overrides {
            found.resolved.push((ov, 0.78, "polymorphic_override"));
        }
    }
}

/// Of several candidates, those that fit the call: its source tree, platform, labels and scope.
pub(super) fn narrow<'a>(cx: &Call<'_, 'a>, found: &mut Found<'a>) {
    let &Call {
        file, ref caller_qname, ref callee_name, receiver, arg_count, call_labels, src_sym,
        src_sym_id, kt_infix,
        ..
    } = cx;
    let &File { repo, src_file, .. } = file;
    let &Repo {
        file_by_id, sym_by_id, syms_by_name, syms_by_type_method, resolved_bases_by_sym_id,
        includes, module_bindings, kotlin_package, swift_targets, swift_sigs,
        ..
    } = repo;
    // Java: a call reaches one copy of a class, the one in the caller's tree.
    if src_file.language == Language::Java && found.resolved.len() > 1 {
        let paths: Vec<&str> = found.resolved.iter().map(|(m, _, _)| repo.path_of(m)).collect();
        prefer_caller_tree(&mut found.resolved, &src_file.path, &paths);
    }

    // Kotlin multiplatform: a declaration in a source set of another platform family is not
    // visible to the caller (a `jvmTest` call never reaches a `nonJvmMain` or `nativeMain` one).
    if src_file.language == Language::Kotlin && found.resolved.len() > 1 {
        let visible = |d: &ResolverSymbol| {
            file_by_id
                .get(&d.file_id)
                .is_none_or(|f| f.language != Language::Kotlin || kotlin_platforms_compatible(&src_file.path, d, &f.path))
        };
        if found.resolved.iter().any(|(d, _, _)| visible(d)) {
            found.resolved.retain(|(d, _, _)| visible(d));
        }
    }

    // Kotlin multiplatform: a call that reaches an `actual` declaration also calls its
    // `expect` declaration (same package, same name and kind); common code calling the
    // `expect` stays a caller of each platform's `actual`.
    if src_file.language == Language::Kotlin && found.resolved.iter().any(|(d, _, _)| d.is_kt_actual()) {
        let mut seen: HashSet<i64> = found.resolved.iter().map(|(d, _, _)| d.id).collect();
        let mut extra: Vec<(&ResolverSymbol, f64, &'static str)> = Vec::new();
        for &(d, w, why) in found.resolved.iter() {
            if !d.is_kt_actual() {
                continue;
            }
            let expect = syms_by_name.get(d.name()).into_iter().flatten().copied().find(|e| {
                e.is_kt_expect()
                    && e.kind == d.kind
                    && e.arity_max == d.arity_max
                    && e.qualified_name() == d.qualified_name()
                    && kotlin_package.get(&e.file_id) == kotlin_package.get(&d.file_id)
            });
            if let Some(e) = expect {
                if seen.insert(e.id) {
                    extra.push((e, w, why));
                }
            }
        }
        found.resolved.extend(extra);
    }
    // Kotlin bare call: a top-level function it cannot see (another package, not imported)
    // gives way to the ones it can (`makeString(n)` with `import io.ktor.client.tests.utils.*`).
    if src_file.language == Language::Kotlin
        && receiver.is_none()
        && !kt_infix
        && found.resolved.iter().any(|(d, _, _)| {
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
        if !visible.is_empty() && few(&visible) {
            found.resolved.clear();
            let w = if visible.len() == 1 { 0.8 } else { 0.6 };
            for dst in visible {
                found.resolved.push((dst, w, "kotlin_visible_fn"));
            }
        } else if !visible.is_empty() {
            found.resolved.clear();
        }
    }

    // The overrides and `actual` declarations added above can be private too.
    found.resolved.retain(|(dst, _, _)| !cx.closed_here(dst));

    if picks_by_arg_count(src_file.language) {
        if let Some(argc) = arg_count {
            found.resolved.retain(|(dst, _, reason)| {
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
            if src_file.language == Language::CSharp && found.resolved.iter().filter(|(_, _, r)| is_ext(r)).count() > 3 {
                found.resolved.retain(|(_, _, r)| !is_ext(r));
            }
        }
    }

    if src_file.language == Language::C && found.resolved.len() == 1 {
        let header = found.resolved[0].0;
        if module_bindings.get(&header.file_id)
            .and_then(|b| b.get(header.name()))
            .is_some_and(|v| v == "@conditional_extern")
        {
            let mut known = cx.file.conditional_defs.borrow_mut();
            let defs = known.entry(header.id).or_insert_with(|| {
                let defs = syms_by_name.get(header.name()).into_iter().flatten().copied();
                defs.filter(|s| {
                    s.kind == SymbolKind::Function && s.exported
                        && file_by_id.get(&s.file_id).is_some_and(|f| f.path.ends_with(".c"))
                        && visible_headers(s.file_id, includes).is_some_and(|ids| ids.contains(&header.file_id))
                })
                .collect()
            });
            let mut external = defs.iter().copied().filter(|s| arg_count.is_none_or(|k| s.matches_arity(k)));
            if let (Some(def), None) = (external.next(), external.next()) {
                found.resolved[0] = (def, 0.94, "conditional_extern");
            }
        }
    }

    // Swift finds a bare name in the innermost enclosing type first: its members shadow
    // same-named members of sibling or outer types (`emit(...)` inside one container of a
    // file that declares `emit` in three).
    if src_file.language == Language::Swift && receiver.is_none() && found.resolved.len() > 1 {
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
        let best = found.resolved.iter().map(|(d, _, _)| depth(d)).max().unwrap_or(0);
        if best > 0 {
            found.resolved.retain(|(d, _, _)| depth(d) == best);
        }
    }
    // A function declared inside the caller's body shadows same-named local functions of
    // other bodies (`localExecute` in two test methods of one class).
    if src_file.language == Language::Swift && receiver.is_none() && found.resolved.len() > 1 {
        if let Some(s) = src_sym {
            let local = |d: &ResolverSymbol| {
                d.file_id == s.file_id
                    && d.id != s.id
                    && s.start_line <= d.start_line
                    && d.end_line <= s.end_line
            };
            if found.resolved.iter().any(|(d, _, _)| local(d)) {
                found.resolved.retain(|(d, _, _)| local(d));
            }
        }
    }
    if let (Language::Swift, Some(call)) = (src_file.language, call_labels) {
        if found.resolved.iter().any(|(d, _, _)| swift_sigs.contains_key(&d.id)) {
            let before = found.resolved.clone();
            swift_pick_overloads(&mut found.resolved, call, &swift_sigs, &swift_targets);
            if found.resolved.is_empty() {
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
                                    found.resolved.push((*m, *w, "typed_recv_inherited"));
                                }
                            }
                            queue.push((base_id, depth + 1));
                        }
                    }
                }
                swift_pick_overloads(&mut found.resolved, call, &swift_sigs, &swift_targets);
            }
        }
    }
}
