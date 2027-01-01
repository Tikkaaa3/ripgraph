//! Links by a name alone.

use super::*;

/// A name that only one declaration has.
pub(super) fn by_unique_name<'a>(cx: &Call<'_, 'a>, found: &mut Found<'a>) {
    let &Call { file, ref callee_name, receiver, src_sym_id, src_is_test, recv_is_call, kt_infix, .. } = cx;
    let &File { repo, src_file, file_id, ignored_calls, .. } = file;
    let &Repo { file_by_id, syms_by_name, nested_name_counts, rust_ws, .. } = repo;
    // Priority 5: Conservative global name fallback ONLY if unambiguous, same language family,
    // Cargo.toml-reachable, non-`self.` receiver, and visibility/kind-compatible.
    // Note: `unique_global` uses `weight = 0.55` (< 0.80 cycle gate), so `cycles` ignores it
    // while `impact`, `path`, and `find` follow genuine unique domain calls (`writer.remove_unused_images`).
    // For untyped dot-instance calls (`x.foo()`), we require:
    //   - target is NOT a free `Function` (blocks `meta.is_file()` -> `mcp/clients.rs:is_file`)
    //   - target is `exported` (blocks cross-file private `Zones::when` from GPUI `.when()`)
    //   - distinctive domain name (`snake_case` >= 7 chars OR any name >= 10 chars, blocking
    //     short fluent/builder methods like `.when()`, `.child()`, `.flex()`, `.focus()`, `.clear()`)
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
    let is_rust_module = src_file.language == Language::Rust
        && receiver.is_some_and(|on| crate::parser::is_rust_module_path(on.0));
    let dot_name_is_distinctive =
        (callee_name.contains('_') && callee_name.len() >= 7) || callee_name.len() >= 10 || found.on_go_interface;
    if found.resolved.is_empty()
        && !kt_infix
        && !found.is_self_recv_call
        && !cx.names_type()
        && (!found.has_known_external_type || found.external_type_is_guess)
        && (!is_dot_instance_call || dot_name_is_distinctive)
        && callee_name.len() >= 4
        && !ignored_calls.contains(callee_name.as_str())
        && !ignored_calls.contains(callee_name.to_ascii_lowercase().as_str())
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
                                | Language::Php
                        )
                        && s.kind == SymbolKind::Method
                    {
                        return false;
                    }
                    if is_rust_module && s.kind == SymbolKind::Method {
                        return false;
                    }
                    // C#: the members of the classes around the call were looked up above, and a class is
                    // made with `new`. What is left is a `using static`, also one of the whole project.
                    if receiver.is_none() && src_file.language == Language::CSharp && !(s.kind == SymbolKind::Method && s.is_static()) {
                        return false;
                    }
                    if receiver.is_none() && src_file.language.is_c() && !cx.cpp_names_bare(s) && !cpp::is_cpp_constructor(s) {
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
            let mut effective_hits = if !prod_hits.is_empty() {
                prod_hits
            } else if !src_is_test {
                // Production code must NEVER fall back to test fixtures (`tests/...`)
                Vec::new()
            } else {
                code_hits
            };
            repo.without_cpp_overrides(src_file, &mut effective_hits);
            // A `.d.ts` file describes what a JS file has: JS code calls the function itself, TS code sees the description.
            if src_file.language.is_js() && effective_hits.len() > 1 {
                let is_js = |s: &ResolverSymbol| file_by_id.get(&s.file_id).is_some_and(|f| f.language == Language::JavaScript);
                let is_description = |s: &ResolverSymbol| repo.path_of(s).ends_with(".d.ts");
                let in_js = src_file.language == Language::JavaScript;
                let is_seen = |s: &ResolverSymbol| if in_js { !is_description(s) } else { !is_js(s) };
                if effective_hits.iter().any(|s| is_js(s)) && effective_hits.iter().any(|s| is_description(s)) {
                    effective_hits.retain(|s| is_seen(s));
                }
            }
            let nested_comp = if receiver.is_none()
                && src_file.language.is_js()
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
                if !repo.hidden_from_global(src_file, effective_hits[0]) && cx.takes(effective_hits[0]) {
                    found.resolved.push((effective_hits[0], 0.55, "unique_global"));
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
                        if !repo.hidden_from_global(src_file, dst) && cx.takes(dst) {
                            found.resolved.push((dst, 0.35, "low_conf_global"));
                        }
                    }
                }
            }
        }
    }
}

/// Links by name alone that an import or a private member contradicts.
pub(super) fn drop_library_names(cx: &Call, found: &mut Found) {
    let &Call { file, ref caller_qname, ref callee_name, receiver, .. } = cx;
    let &File { repo, src_file, file_id, .. } = file;
    let &Repo { library_types, .. } = repo;
    // However the receiver was typed.
    found.resolved.retain(|(dst, _, _)| !cx.closed_here(dst) && (!dst.is_kt_ext() || file.extension_visible(dst)));

    // `import kotlinx.coroutines.delay`: a call by that name is the library's, so a repo
    // declaration found by name alone is not it. What the calling class, its supertypes or the
    // receiver's type prove stays. In Java and PHP an import names bare calls only; in Kotlin
    // extension functions as well.
    if (receiver.is_none() || src_file.language == Language::Kotlin)
        && !found.resolved.is_empty()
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
        found.resolved.retain(|(dst, _, why)| {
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
}
