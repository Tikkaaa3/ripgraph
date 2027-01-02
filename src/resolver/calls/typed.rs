//! Receivers of a known type: what the type is, which class it means and which member is called.

use super::*;

/// A receiver whose type is known: `x.m()` where `x` is declared, assigned or returned, `T::m()`.
pub(super) fn on_type<'a>(
    cx: &Call<'_, 'a>,
    receiver: &Receiver,
    found: &mut Found<'a>,
    barrel_cache: &mut BarrelCache,
) {
    let &Receiver { recv, .. } = receiver;
    let &Call { file, fn_local_binds, .. } = cx;
    let &File { repo, src_file, file_id, file_imp_binds, mod_local_binds, .. } = file;
    let &Repo { syms_by_name, library_types, ts_external_bindings, .. } = repo;
    let supertypes_by_class = file.supertypes_by_class;
    let Some((mut type_name, ty_src, mut chain_cls)) = receiver_type(cx, receiver, found, barrel_cache) else {
        return add_own_of_object(found);
    };
    // Kotlin: `Any` has three members. For another one the type was narrowed, and the parser did not see how.
    if src_file.language == Language::Kotlin && type_name == "Any" && !matches!(cx.callee_name.as_str(), "equals" | "hashCode" | "toString") {
        return;
    }
    if src_file.language == Language::Swift {
        // `HTTPClient.Response.make()`
        let path = &receiver.recv_raw.0;
        if path.contains('.') && !cx.recv_is_call && path.split('.').all(|name| name.starts_with(|c: char| c.is_ascii_uppercase())) {
            type_name = path.replace('.', "::");
        }
        if let Some(class) = file.swift_type(&type_name, cx.owner_caller) {
            type_name = class.name().to_string();
            chain_cls = Some(class);
        }
    }
    if src_file.language == Language::Cpp {
        // Two files use the name for different types.
        if file.cpp_name(&type_name) == Some(None) {
            return;
        }
        match cx.cpp_object_type(type_name) {
            Ok(ty) => type_name = ty,
            // `outputs[i].Amount()` where only the type of `outputs` is known, or that of another
            // class's field: nothing is known.
            Err(unproven) => {
                if let Some(unproven) = unproven.filter(|_| ty_src != TySource::Guess) {
                    found.has_known_external_type = true;
                    found.external_type_unproven = unproven || ty_src != TySource::Hierarchy;
                }
                return;
            }
        }
    }
    let java_outer =
        type_name.rsplit_once_cc().map(|(o, _)| o).filter(|_| src_file.language == Language::Java);
    found.type_is_declared = ty_src == TySource::Hierarchy;
    let by_member_name = src_file.language.is_js()
        && cx.is_on_other_object()
        && !cx.path.is_some_and(|path| path.ends_with("()"))
        && !found.type_by_path.get()
        && !found.type_from_receiver.get();
    found.type_by_name = ty_src == TySource::Guess || by_member_name;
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
    // Not in C++: `fmt::format_int format_int(42);` is a variable.
    // Nor in C#, where `Policy Policy` is one too.
    let has_aliases = !matches!(src_file.language, Language::Cpp | Language::CSharp);
    if let Some(aliased) = fn_local_binds
        .filter(|_| has_aliases)
        .and_then(|m| m.get(clean_type.as_str()))
        .and_then(|types| cx.type_here(types))
        .or_else(|| mod_local_binds.filter(|_| has_aliases).and_then(|m| m.get(&clean_type)))
    {
        if !aliased.starts_with('@') && aliased != clean_type.as_str() {
            clean_type = aliased.to_string();
        }
    }
    found.dispatch_type = Some(clean_type.clone());
    // `const model = new Model()`, and not a type that a function of another file gives.
    let near = Some(&clean_type).filter(|_| !cx.recv_is_call && !found.type_by_path.get()).and_then(|ty| cx.nearest_js_class(ty));
    let mut lex_cls = near.or_else(|| class_of(cx, &type_name, &clean_type, chain_cls, php_qualified, java_outer, barrel_cache));
    if src_file.language == Language::CSharp && found.type_from_receiver.get() {
        // `User.GetUserId()`: a property named like a class that has no such member.
        let named = cx.csharp_class_named(&clean_type, cx.type_args.1);
        let named = named.filter(|class| repo.has_member(class.id, cx.callee_name.as_str(), Language::CSharp));
        lex_cls = named.or(lex_cls);
    } else if src_file.language == Language::CSharp {
        found.type_args = csharp_known_args(&type_name);
        found.csharp_type = Some(type_name.clone());
        if let Some(count) = found.type_args.filter(|count| lex_cls.is_none_or(|class| class.type_param_count() != *count)) {
            lex_cls = cx.csharp_class_named(&clean_type, count).or(lex_cls);
        }
    }
    let is_library_call = is_swift_library_call(cx, &clean_type);
    if let Some(cls) = lex_cls {
        in_class(cx, cls, &clean_type, ty_src, found, barrel_cache);
    } else if !is_library_call {
        in_types_named(cx, &clean_type, found);
        cx.keep_traits_in_scope(&clean_type, found, barrel_cache);
    }
    on_enum_case(cx, &clean_type, lex_cls, found);
    if let Some(class) = lex_cls.filter(|_| found.resolved.is_empty()) {
        in_swift_extensions(cx, class, found);
    }
    if lex_cls.is_none() && !is_library_call && found.resolved.is_empty() {
        in_swift_library_protocols(cx, &clean_type, found);
    }
    csharp_extension_of(cx, &clean_type, lex_cls, found);
    // Kotlin: an extension function is in scope only in its package or through an
    // import. One reached through the receiver's type from elsewhere is another
    // package's same-named extension (`HttpMessage.contentLength()` in a file that
    // imports only `ApplicationRequest.contentLength()`).
    // A guessed receiver type that only reached such extensions was a wrong guess.
    if src_file.language == Language::Kotlin && !found.resolved.is_empty() {
        found.resolved.retain(|(d, _, _)| {
            !d.is_kt_ext()
                || cx.file.extension_visible(d)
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
    // Rust: the `index.val` of a `Value<T>` is a `String` for one caller and something else for the next.
    let is_given = clean_type.ends_with(crate::rust_types::BOUND) && cx.path.is_some_and(|path| !path.starts_with("self."));
    if found.resolved.is_empty()
        && !is_given
        && (ty_src != TySource::Guess || src_file.language != Language::Php)
        && clean_type
            .chars()
            .next()
            .map(|c| c.is_ascii_uppercase())
            .unwrap_or(false)
        // A type that is only a guess is no better known because just another language has its name.
        && !syms_by_name.get(clean_type.as_str()).into_iter().flatten().any(|s| ty_src == TySource::Guess || cx.file.can_mean(s))
        && (src_file.language == Language::Rust || !supertypes_by_class.contains_key(clean_type.as_str()))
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
            && (ty_src != TySource::Hierarchy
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
            found.external_type_unproven = ty_src != TySource::Hierarchy;
            found.dispatch_class_id = None;
        }
    }
    // TS/JS: the receiver's type is imported from an external package
    // (`import { Worker } from 'node:worker_threads'; new Worker(..).on(..)`), even if the
    // repo has its own symbols of that name.
    if found.resolved.is_empty()
        && src_file.language.is_js()
        && ts_external_bindings
            .get(file_id)
            .is_some_and(|s| s.contains(clean_type.as_str()))
        && file_imp_binds.and_then(|m| m.get(clean_type.as_str())).is_none()
    {
        found.has_known_external_type = true;
        found.external_type_is_guess = false;
        found.external_type_unproven = ty_src != TySource::Hierarchy || cx.file.outside(&[clean_type.as_str()]) != CallResult::Outside;
    }
    add_own_of_object(found);
}

/// TypeScript: `const fake: Service = { ping() {} }; fake.ping()` runs this `ping`.
fn add_own_of_object(found: &mut Found) {
    if let Some(own) = found.in_object {
        found.resolved.retain(|(d, ..)| d.id != own.id);
        found.resolved.push((own, 0.96, "local_object_method"));
    }
}

/// The type of the receiver, with the class a chain of calls ends in.
fn receiver_type<'a>(
    cx: &Call<'_, 'a>,
    receiver: &Receiver,
    found: &mut Found<'a>,
    barrel_cache: &mut BarrelCache,
) -> Option<(String, TySource, Option<&'a ResolverSymbol>)> {
    let &Receiver { recv_raw, recv_tail, is_super_recv, .. } = receiver;
    let &Call { file, ref callee_name, ref closure_ty, owner_caller, recv_is_call, recv_fn_call, .. } = cx;
    let &File { repo, src_file, file_id, ref recv_types, .. } = file;
    let &Repo {
        file_by_id, sym_by_file_qname, syms_by_name, syms_by_type_method,
        library_types, field_type_by_owner, fn_return_type_by_owner,
        fn_return_owner_conflicts, free_fn_return_types_by_name, csharp_ext_methods,
        ..
    } = repo;
    let supertypes_by_class = file.supertypes_by_class;
    let known_class_names = file.known_class_names;
    let caller_owner = owner_caller
        .rsplit_once_cc()
        .or_else(|| owner_caller.rsplit_once('.'))
        .map(|(o, _)| o);

    let caller_owner_ref = caller_owner;
    let resolve_fn_ret = |fname: &str| -> Option<(String, TySource)> {
        recv_types.ret(caller_owner_ref, fname).map(|(t, s)| (t.to_string(), s))
    };
    let resolve_field_ty = |fname: &str| -> Option<(String, TySource)> {
        recv_types.field(caller_owner_ref, fname).map(|(t, s)| (t.to_string(), s))
    };

    // A call result (`$this->compiler()`) is never a local variable.
    let is_swift_path = src_file.language == Language::Swift && (cx.swift_value.is_some() || recv_raw.contains('.'));
    // Nor is the member of a value: `self.store.load()` with a local `store`.
    let is_member = cx.path.is_some();
    let raw_local_bind = if recv_is_call || is_member || cx.recv_is_scope || is_swift_path {
        None
    } else if cx.kt_value.is_some() {
        cx.lookup_file_bind(recv_tail)
    } else {
        cx.lookup_recv_bind(recv_tail)
    };
    let is_local = raw_local_bind.is_some();
    let is_untyped_rust = src_file.language == Language::Rust && !is_member && !recv_is_call && cx.is_untyped_local(recv_tail);
    let untyped_local = is_untyped_rust || !recv_raw.contains('.')
        && raw_local_bind.as_deref().is_some_and(|b| match src_file.language {
            Language::Rust => b == "@local" || b.starts_with(crate::parser::VALUE_PATH),
            Language::Cpp | Language::Swift | Language::CSharp => b.starts_with('@'),
            _ => false,
        });
    let is_unknown = !recv_raw.contains('.') && !recv_is_call && !is_member && raw_local_bind.is_none_or(|b| b == "@local" || src_file.language.is_js() && b.starts_with(crate::parser::VALUE_PATH));
    let is_path = src_file.language.is_js() && raw_local_bind.as_deref().is_some_and(|b| b.starts_with(crate::parser::VALUE_PATH));
    let type_elsewhere = || cx.type_elsewhere(recv_tail).filter(|_| is_unknown).map(|ty| (ty.to_string(), TySource::Guess));
    found.recv_member_root = raw_local_bind
        .as_deref()
        // `const env = server.environments.ssr` with a `server: Server`
        .and_then(|s| s.strip_prefix("@member:").or_else(|| {
            let (root, steps) = s.strip_prefix(crate::parser::VALUE_PATH)?.strip_prefix('=')?.split_once('.')?;
            (src_file.language.is_js() && !steps.contains('(')).then_some(root)
        }))
        .map(str::to_string);

    // Local object literal (`const mock = { ping: () => 5 }; mock.ping()` or
    // `let catsService = { findAll: () => ['test'] }; catsService.findAll()`):
    // link to the object literal's own method if indexed, and NEVER fall through
    // to class methods with the same name (`Plain::ping`, `CatsService::findAll`)!
    if let Some(ref obj_tag) = raw_local_bind {
        if obj_tag.starts_with("@obj") {
            // `mock[key].ping()` is on what the object holds.
            if let Some(obj_qname) = obj_tag.strip_prefix(crate::parser::JS_OBJECT).filter(|_| !cx.is_element) {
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
        } else if src_file.language.is_js() && !cx.is_element {
            // `const mock: Service = { .. }; mock.ping()` is a call of `Service::ping` too.
            found.in_object = cx.in_typed_object(recv_tail);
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
        Some(s) if s.starts_with(crate::parser::VALUE_PATH) => {
            let path = &s[crate::parser::VALUE_PATH.len()..];
            if src_file.language == Language::Swift {
                cx.swift_path_type(path, caller_owner_ref, 0).map(|ty| (ty, TySource::Hierarchy))
            } else {
                // A guess that has no such member is a wrong one, and hides what the other rules find.
                let has_it = |class: &str| syms_by_type_method.contains_key(&(class, callee_name.as_str()));
                let is_likely = |ty: &str| src_file.language == Language::Rust || has_it(ty) || recv_types.above(ty).iter().any(|class| has_it(class));
                cx.value_type(path, caller_owner_ref).filter(|(ty, src)| *src == TySource::Hierarchy || is_likely(ty))
            }
        }
        Some(s) if s.starts_with(crate::parser::JS_LIKELY) => {
            Some((s[crate::parser::JS_LIKELY.len()..].to_string(), TySource::Guess))
        }
        Some(s) if s.starts_with("@ret:") => resolve_fn_ret(&s[5..]),
        Some(s) if s.starts_with("@field:") => resolve_field_ty(&s[7..]),
        Some(s) if src_file.language == Language::Cpp => {
            cx.cpp_bound_type(s, barrel_cache).map(|ty| (ty, TySource::Hierarchy))
        }
        Some(s) if src_file.language == Language::CSharp => {
            cx.csharp_bound_type(s, barrel_cache).map(csharp_sure)
        }
        other => other.map(|s| (s.to_string(), TySource::Hierarchy)),
    };

    // Java: the class a chain's last call returns when it is nested in that call's
    // owner (`Tailer.builder()` returns `Tailer::Builder`, not another `Builder`).
    let mut chain_cls: Option<&ResolverSymbol> = None;
    let is_open = found.resolved.is_empty() && !found.has_known_external_type && !is_super_recv && closure_ty.is_none();
    let csharp_type = if is_open { cx.csharp_receiver_type(&recv_raw, barrel_cache) } else { None };
    let java_csharp_chain_type: Option<(String, TySource)> = if csharp_type.is_none() && matches!(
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
        let first_bind = if is_member { None } else { cx.lookup_recv_bind(first) };
        let swift_path = first_bind.filter(|_| src_file.language == Language::Swift);
        let swift_path = swift_path.and_then(|b| b.strip_prefix(crate::parser::VALUE_PATH));
        let swift_type = swift_path.and_then(|path| cx.swift_path_type(path, caller_owner_ref, 0));
        let mut cur_ty: Option<(String, TySource)> = first_bind
            .and_then(|b| {
                if swift_type.is_some() {
                    swift_type.clone().map(|ty| (ty, TySource::Hierarchy))
                } else if let Some(path) = b.strip_prefix(crate::parser::VALUE_PATH).filter(|_| src_file.language == Language::Kotlin) {
                    cx.value_type(path, caller_owner_ref)
                } else if b.starts_with('@') {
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
            let ct = cx.java_bound_with(ct, seg.trim_end_lit("()"));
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
                    let mut tys = hits.iter().filter_map(|(_, owner, _)| {
                        let owner_short = owner.rsplit_cc().next().unwrap_or(owner);
                        fn_return_type_by_owner.get(&(owner_short, m))
                    });
                    let first = tys.next()?;
                    tys.all(|t| t == first).then_some(first)
                };
                // An inherited method (`LockableFileWriter.builder().setFile(f)`, from
                // `AbstractOriginSupplier`). One that returns its receiver keeps the class.
                if own.is_none() && src_file.language.is_jvm() {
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
                // C#: another `Retry()` may give a `RetryPolicy<T>`.
                let open = if src_file.language == Language::CSharp { "<" } else { "" };
                cur_ty = own.or_else(ext).map(|s| (format!("{s}{open}"), src));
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
                        // Thousands of classes have the name `Builder`, but not in this one.
                        let mut hits: Vec<&ResolverSymbol> = syms_by_type_method
                            .get(&(&owner_short, t))
                            .into_iter()
                            .flatten()
                            .copied()
                            .filter(|c| {
                                let outer = c.qualified_name().strip_suffix(nested.as_str());
                                repo.is_class_like(c) && outer.is_some_and(|outer| outer.is_empty() || outer.ends_with("::"))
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

    // `self.app.store.load()`
    let member_type = || {
        let path = cx.path?;
        let ty = match src_file.language {
            Language::Rust | Language::Python => cx.path_type(path, caller_owner_ref, 0)?,
            language if language.is_js() => cx.path_type(path, caller_owner_ref, 0)?,
            Language::Kotlin => {
                let has_it = |ty: &str| syms_by_type_method.contains_key(&(ty, callee_name.as_str()));
                let guess = || cx.kotlin_given_type(path).filter(|ty| has_it(ty)).map(|ty| (ty.to_string(), TySource::Guess));
                return cx.kotlin_path_type(path, caller_owner_ref, 0, Some(callee_name.as_str())).map(|ty| (ty, TySource::Hierarchy)).or_else(guess);
            }
            _ => return None,
        };
        found.type_by_path.set(true);
        Some((ty, TySource::Hierarchy))
    };
    let swift_type = || {
        let is_value = is_swift_path || !recv_raw.starts_with(|c: char| c.is_ascii_uppercase());
        if src_file.language != Language::Swift || !is_value || raw_local_bind.is_some() {
            return None;
        }
        let ty = cx.swift_path_type(cx.swift_value.unwrap_or(&recv_raw), caller_owner_ref, 0)?;
        Some((ty, TySource::Hierarchy))
    };

    // `Snippet::source(text).path(..)` with `use annotate_snippets::Snippet;`, here or in the file
    // that this one has it from. What a further step gives is not known.
    let outside_class = || {
        let path = cx.path.filter(|_| src_file.language == Language::Rust)?;
        let (first, more) = path.split_once('.').unwrap_or((path, ""));
        let class = first.strip_suffix("()")?.rsplit_once("::")?.0.split("::").next()?;
        let from = cx.file.file_imp_binds.and_then(|binds| binds.get(class)).map_or(*file_id, |(from, _)| from);
        repo.rust_external_bindings.get(&from).filter(|names| names.contains(class)).map(|_| (class, more.is_empty()))
    };
    // `impl CommandExt for Command` gives it a method.
    let has_trait = |class: &str| {
        let is_class = || cx.path.and_then(|path| cx.path_type(path, caller_owner_ref, 0)).is_some_and(|ty| ty == class);
        repo.traits_with(class, callee_name.as_str()).next().is_some() && is_class()
    };
    let outside_class = || outside_class().filter(|(class, _)| !has_trait(class));
    if let Some((class, is_only)) = outside_class().filter(|_| found.resolved.is_empty() && !found.has_known_external_type) {
        found.has_known_external_type = true;
        found.external_type_unproven = !is_only || cx.file.outside(&[class]) != CallResult::Outside;
    }

    // PHP `parent::m()` names a class, never the type of a field called `$parent`.
    let inferred_type: Option<(String, TySource)> = if found.has_known_external_type
        || is_super_recv
        || !found.resolved.is_empty()
    {
        None
    } else {
        // C++ `file::dup(fd)`: the class, not a field of that name.
        let cpp_scope = || {
            let is_scope = src_file.language == Language::Cpp && cx.recv_is_scope;
            found.type_from_receiver.set(is_scope);
            is_scope.then(|| (recv_tail.to_string(), TySource::Hierarchy))
        };
        closure_ty
            .clone()
            .or_else(cpp_scope)
            .or_else(swift_type)
            .or_else(member_type)
            .or(csharp_type)
            .or(java_csharp_chain_type)
            .or_else(|| {
                // `Buffer().write(bytes).flush()`, where the `write`s give different types.
                let is_chain = src_file.language == Language::Kotlin && recv_is_call && recv_raw.contains('.');
                let path = is_chain.then(|| format!("{recv_raw}()"))?;
                let ty = cx.kotlin_path_type(&path, caller_owner_ref, 0, Some(callee_name.as_str()))?;
                Some((ty, TySource::Hierarchy))
            })
            .or_else(|| {
                if src_file.language != Language::Cpp || cx.recv_is_scope || !recv_raw.contains('.') {
                    return None;
                }
                cx.cpp_type_of(&recv_raw, barrel_cache).map(|ty| (ty, TySource::Hierarchy))
            })
            .or_else(|| {
                let (lambdas, name) = crate::parser::lambdas_and_path(cx.kt_value?);
                Some((cx.kotlin_lambda_member(lambdas, name, caller_owner_ref, 0)?, TySource::Hierarchy))
            })
            .or_else(|| resolved_local_bind.clone().filter(|(_, src)| !is_path || *src == TySource::Hierarchy))
            .or_else(|| {
                // `private val source = randomSource(4)`
                let is_property = src_file.language == Language::Kotlin && !recv_is_call && !recv_raw.contains('.') && !is_local;
                cx.kotlin_property_value(caller_owner_ref.filter(|_| is_property)?, recv_tail, 0, Some(callee_name.as_str())).map(|ty| (ty, TySource::Hierarchy))
            })
            .or_else(|| if src_file.language.is_js() { type_elsewhere() } else { None })
            .or_else(|| resolved_local_bind.filter(|_| is_path))
            .or_else(|| {
                // `gArgs.GetArg()`, `Params().GetConsensus()`: a prototype has the type its
                // function returns.
                if src_file.language != Language::Cpp || cx.recv_is_scope || untyped_local {
                    return None;
                }
                if let Some(ty) = cx.made_receiver.and_then(|made| cx.type_of_call(made, barrel_cache)) {
                    return Some((ty, TySource::Hierarchy));
                }
                if let Some(ty) = cx.cpp_test_field(recv_tail).filter(|_| !recv_is_call && !recv_raw.contains('.')) {
                    return Some((ty, TySource::Hierarchy));
                }
                if resolve_field_ty(recv_tail).is_some_and(|(_, src)| src != TySource::Guess) {
                    return None;
                }
                if let Some(ty) = cx.cpp_header_global(recv_tail, recv_is_call) {
                    return Some((ty, TySource::Hierarchy));
                }
                // `CSHA1().Write()`
                (recv_is_call && known_class_names.contains(recv_tail))
                    .then(|| (recv_tail.to_string(), TySource::Hierarchy))
            })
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
                // self.ignore {..}`) is no evidence of it. A C++ `auto` local often has the name of
                // a field of its type (`auto& chainman = node.chainman`).
                if untyped_local && !matches!(src_file.language, Language::Cpp | Language::Swift | Language::Rust) {
                    return None;
                }
                if untyped_local || src_file.language == Language::Cpp && cx.made_receiver.is_some() {
                    let is_cpp = src_file.language == Language::Cpp;
                    let (ty, _) = recv_types.receiver(None, recv_tail, false)?;
                    let held = if is_cpp { cx.cpp_object_type(ty.to_string()).ok()? } else { ty.to_string() };
                    let class = held.split('<').next()?.rsplit_cc().next()?;
                    let above = supertypes_by_class.get(class).filter(|_| !is_cpp).into_iter().flatten().copied();
                    let has_it = above.chain([class]).any(|class| syms_by_type_method.contains_key(&(class, callee_name.as_str())));
                    return has_it.then_some((held, TySource::Guess));
                }
                // A Java instance chain (`delegate.getComparator().m()`) whose steps
                // were not typed: its last step is a call on another object, so the
                // caller's own class is no evidence of its type.
                let java_instance_chain = src_file.language == Language::Java
                    && recv_is_call
                    && recv_raw.contains('.')
                    && recv_raw.starts_with(|c: char| c.is_ascii_lowercase() || c == '_');
                let is_other = java_instance_chain || cx.is_on_other_object();
                let tail_owner = if is_other { None } else { caller_owner_ref };
                let made = cx.made_receiver.filter(|_| src_file.language != Language::CSharp);
                if let Some(ty) = made.and_then(|made| cx.type_of_call(made, barrel_cache)) {
                    return Some((ty, TySource::Hierarchy));
                }
                let is_result = recv_is_call
                    && (src_file.language == Language::Php || src_file.language == Language::Rust)
                    && recv_fn_call.is_none()
                    || recv_is_call && src_file.language == Language::Kotlin
                    || cx.path.is_some_and(|path| path.ends_with("()"));
                // A member of the caller's class or a local with the name of this member.
                let of_other_owner = || {
                    let own = recv_types.receiver(caller_owner_ref, recv_tail, is_result).map(|(ty, _)| ty);
                    let local = || cx.lookup_recv_bind(recv_tail).filter(|ty| !ty.starts_with('@') && !is_result);
                    own.filter(|_| is_member && is_other).or_else(|| local().filter(|_| is_member)).map(|ty| (ty, TySource::Guess))
                };
                // `parent.id.child()`: the only `id` elsewhere is a `str`, and the one of this class has a `child()`.
                let has_it = |ty: &str| {
                    let class = ty.split('<').next().unwrap_or(ty).rsplit_cc().next().unwrap_or(ty);
                    let above = supertypes_by_class.get(class).into_iter().flatten().copied();
                    above.chain([class]).any(|class| syms_by_type_method.contains_key(&(class, callee_name.as_str())))
                };
                // `controller.begin()` in the file with `const begin = ..`: the `controller: AbortController` of a type elsewhere
                // says nothing of this variable.
                let in_file = (*file_id, callee_name.as_str());
                let mut own = [repo.syms_by_file_name, repo.escaping_by_file_name].into_iter().filter_map(|table| table.get(&in_file)).flatten();
                let has_own = src_file.language.is_js() && is_local && own.any(|s| s.kind == SymbolKind::Function);
                let is_known = |ty: &str| !has_own || known_class_names.contains(ty);
                let by_name = recv_types.receiver(tail_owner, recv_tail, is_result).filter(|(ty, src)| *src != TySource::Guess || is_known(ty));
                // `app.viewport.move()`, where several types have a `viewport`, but only one of these has a `move()`. That says
                // nothing of a variable `viewport`, nor when one is a type of a library or when the file imports another with a
                // `move()`.
                let fitting = || {
                    let types = repo.field_types_by_name.get(recv_tail).filter(|_| src_file.language.is_js() && is_member && !is_result)?;
                    let is_alias = |ty: &str| syms_by_name.get(ty).is_some_and(|all| all.iter().any(|s| s.kind == SymbolKind::TypeAlias));
                    let is_known = |ty: &str| ty.starts_with(|c: char| c.is_ascii_lowercase()) || known_class_names.contains(ty) || is_alias(ty);
                    if !types.iter().all(|(_, ty)| is_known(ty)) {
                        return None;
                    }
                    let mut types = types.iter().map(|(_, ty)| *ty).filter(|ty| has_it(ty));
                    let first = types.next()?;
                    let mut imported = cx.file.file_imp_binds.into_iter().flat_map(|binds| binds.targets());
                    let has_own = |class: &str| syms_by_type_method.get(&(class, callee_name.as_str())).is_some_and(|all| all.iter().any(|s| !s.is_static()));
                    let is_other = imported.any(|(_, name)| name != first && has_own(name));
                    (!is_other && types.all(|ty| ty == first)).then_some((first, TySource::Guess))
                };
                by_name
                    .filter(|(ty, src)| !is_member || *src != TySource::Guess || has_it(ty))
                    .or_else(of_other_owner)
                    .or(by_name)
                    .or_else(fitting)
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
                    .map(|(t, s)| {
                        let open = if recv_is_call && src_file.language == Language::CSharp { "<" } else { "" };
                        (format!("{t}{open}"), s)
                    })
            })
            .or_else(|| if src_file.language.is_js() { None } else { type_elsewhere() })
            .or_else(|| {
                let is_value = src_file.language == Language::Kotlin && recv_raw.starts_with(|c: char| c.is_ascii_lowercase());
                let last = cx.path.map(|path| crate::parser::lambdas_and_path(path).1).and_then(|path| path.rsplit('.').next());
                cx.kotlin_likely_type(Some(last.unwrap_or(recv_tail)).filter(|_| is_value)?).map(|ty| (ty, TySource::Guess))
            })
            .map(|(ty, src)| match src_file.language {
                Language::Java => (cx.java_bound_with(&ty, callee_name.as_str()).to_string(), src),
                _ => (ty, src),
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
                let named: Option<String> = if recv_is_call || cx.path.is_some_and(|path| path.ends_with("()")) {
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
                    && (cx.recv_is_scope
                        || recv_raw.contains("::")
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

    let inferred_type = if cx.is_element {
        inferred_type.and_then(|found| cx.element_type(found))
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
            found.external_type_unproven = *src != TySource::Hierarchy;
        }
        !library
    });
    inferred_type.map(|(t, src)| (t, src, chain_cls))
}

impl<'c, 'a> Call<'c, 'a> {
    /// Java: what a type variable of the classes around the call extends. Of `A & B`, the one that has
    /// the member.
    fn java_bound_with<'t>(&self, ty: &'t str, member: &str) -> &'t str
    where
        'a: 't,
    {
        let &Repo { field_type_by_owner, field_owner_conflicts, .. } = self.file.repo;
        let known_class_names = self.file.known_class_names;
        if self.file.src_file.language != Language::Java || known_class_names.contains(ty) {
            return ty;
        }
        let var = format!("{}{ty}", crate::parser::JAVA_TYPE_VAR);
        let bounds = self.owner_caller.rsplit_cc().find_map(|class| {
            field_type_by_owner.get(&(class, var.as_str())).filter(|_| !field_owner_conflicts.contains(&(class, var.as_str())))
        });
        let ty = bounds.copied().unwrap_or(ty);
        if !ty.contains('&') {
            return ty;
        }
        let has_it = |ty: &str| {
            let has = |class: &str| self.file.repo.syms_by_type_method.contains_key(&(class, member));
            has(ty.rsplit_cc().next().unwrap_or(ty)) || self.file.recv_types.above(ty).iter().any(|class| has(class))
        };
        let mut bounds = ty.split('&');
        let first = bounds.next().unwrap_or(ty);
        if has_it(first) { first } else { bounds.find(|ty| has_it(ty)).unwrap_or(first) }
    }

    /// Swift: the type of what the function `name` gives, of the class `owner` or a free one. Only a
    /// proven one.
    fn swift_result(&self, name: &str, owner: Option<&str>, or_free: bool) -> Option<String> {
        let &File { repo, ref recv_types, file_id, file_imports, .. } = self.file;
        let &Repo { fn_return_owner_conflicts, free_fn_return_types_by_name, swift_targets, .. } = repo;
        let short = owner.map(|owner| owner.rsplit_cc().next().unwrap_or(owner));
        if short.is_some_and(|short| fn_return_owner_conflicts.contains(&(short, name))) {
            return None;
        }
        if let Some((ty, _)) = recv_types.ret(owner, name).filter(|(_, src)| *src == TySource::Hierarchy) {
            return Some(ty.to_string());
        }
        let module = swift_targets.get(file_id);
        let seen = |file: &i64| {
            file == file_id || file_imports.is_some_and(|imports| imports.contains(file)) || swift_targets.get(file) == module
        };
        let functions = free_fn_return_types_by_name.get(name).filter(|_| or_free)?;
        let mut types = functions.iter().filter(|(file, _)| seen(file)).map(|(_, ty)| *ty);
        let ty = types.next()?;
        types.all(|other| other == ty).then(|| ty.to_string())
    }

    /// Swift: the type at the end of a path that the parser wrote down: `self.provider.container()`.
    /// Only when every step is proven.
    pub(super) fn swift_path_type(&self, path: &str, owner: Option<&str>, depth: usize) -> Option<String> {
        let &File { repo, ref recv_types, .. } = self.file;
        let is_type = |name: &str| name.starts_with(|c: char| c.is_ascii_uppercase());
        let field = |class: &str, name: &str| {
            if repo.field_owner_conflicts.contains(&(class.rsplit_cc().next().unwrap_or(class), name)) {
                return None;
            }
            recv_types.field(Some(class), name).filter(|(_, src)| *src == TySource::Hierarchy).map(|(ty, _)| ty.to_string())
        };
        // `Token.login` and `Token.user(name)` are a `Token`.
        let is_case = |class: &str, name: &str| repo.swift_cases.contains(&(class.rsplit_cc().next().unwrap_or(class), name));
        let mut steps = path.split('.');
        let first = steps.next()?;
        let mut ty = match first.strip_suffix("()") {
            _ if matches!(first, "self" | "Self") => owner?.to_string(),
            Some(name) if is_type(name) => name.to_string(),
            Some(name) => self.swift_result(name, owner, true)?,
            None if is_type(first) => first.to_string(),
            None => match self.lookup_recv_bind(first) {
                Some(ty) => match ty.strip_prefix(crate::parser::VALUE_PATH) {
                    Some(path) if depth < 4 => self.swift_path_type(path, owner, depth + 1)?,
                    _ if ty.starts_with('@') => return None,
                    _ => ty.to_string(),
                },
                None => owner.and_then(|owner| field(owner, first)).or_else(|| self.file.swift_global(first).map(str::to_string))?,
            },
        };
        for step in steps {
            let class = self.file.swift_type(&ty, self.owner_caller).map(|class| class.name().to_string());
            let class = class.unwrap_or(ty);
            ty = match step.strip_suffix("()") {
                Some("init") => class,
                name if is_case(&class, name.unwrap_or(step)) => class,
                Some(name) if !is_type(name) => match self.swift_result(name, Some(&class), false) {
                    Some(ty) => ty,
                    None => swift_library_result(&class, name)?.to_string(),
                },
                None if !is_type(step) => field(&class, step)?,
                name => format!("{}::{}", class.rsplit_cc().next()?, name.unwrap_or(step)),
            };
        }
        let last = ty.rsplit_cc().next()?;
        // What a generic type holds: another one for every value.
        let is_parameter = matches!(last, "Element" | "Key" | "Value" | "Output" | "Input" | "Success" | "Failure" | "Wrapped" | "Body" | "Content");
        (!is_parameter || self.file.known_class_names.contains(last)).then_some(ty)
    }
}

/// What a function of the Swift library gives: another list, table or text, or a part of a coder.
fn swift_library_result(class: &str, name: &str) -> Option<&'static str> {
    Some(match (class, name) {
        ("Array" | "Set" | "Dictionary", "map" | "compactMap" | "flatMap" | "sorted" | "shuffled") => "Array",
        ("Array", "filter") => "Array",
        ("Set", "filter" | "union" | "intersection" | "subtracting" | "symmetricDifference") => "Set",
        ("Dictionary", "filter" | "mapValues" | "compactMapValues" | "merging") => "Dictionary",
        ("String", "lowercased" | "uppercased" | "replacingOccurrences" | "trimmingCharacters") => "String",
        ("String", "components" | "split") => "Array",
        ("Decoder", "container") => "KeyedDecodingContainer",
        ("Decoder", "unkeyedContainer") => "UnkeyedDecodingContainer",
        ("Decoder", "singleValueContainer") => "SingleValueDecodingContainer",
        ("Encoder", "container") => "KeyedEncodingContainer",
        ("Encoder", "unkeyedContainer") => "UnkeyedEncodingContainer",
        ("Encoder", "singleValueContainer") => "SingleValueEncodingContainer",
        _ => return None,
    })
}

/// The class that a type name means where the call is.
fn class_of<'a>(
    cx: &Call<'_, 'a>,
    type_name: &str,
    clean_type: &str,
    chain_cls: Option<&'a ResolverSymbol>,
    php_qualified: bool,
    java_outer: Option<&str>,
    barrel_cache: &mut BarrelCache,
) -> Option<&'a ResolverSymbol> {
    let &Call { file, ref caller_qname, ref closure_ty, .. } = cx;
    let &File { repo, src_file, file_id, file_imports, file_imp_binds, .. } = file;
    let &Repo {
        file_by_id, sym_by_id, syms_by_name, syms_by_file_name,
        star_imported_files, barrel_star, barrel_named,
        ..
    } = repo;
    // Resolve the exact class symbol `T` in lexical scope BEFORE falling back to
    // global short-name lookup: enclosing fn -> same file -> explicit import -> star import.
    // Prevents `class Model(Base)` in `use_lazy.py` from colliding with `tc/base.py:Model`
    // or `tests/test_aliases.py:test_x::Model(BaseModel)` from colliding with `Model(RootModel)`!
    let mut lex_cls: Option<&ResolverSymbol> = chain_cls.filter(|c| {
        (closure_ty.is_none() || src_file.language == Language::Swift) && c.name() == clean_type
    });
    if php_qualified {
        let suffix = format!("{}.php", type_name.replace('\\', "/"));
        let mut classes = syms_by_name.get(clean_type).into_iter()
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
        lex_cls = java_nested_class(outer, clean_type, src_file, file_imports, &syms_by_name, &file_by_id);
    }
    if lex_cls.is_none() && caller_qname != "<module>" {
        let in_file = syms_by_file_name.get(&(*file_id, clean_type)).into_iter().flatten().copied();
        let local = repo.py_locals.class_seen_from(caller_qname, cx.line, *file_id, clean_type);
        lex_cls = local.or_else(|| in_file.filter(|c| repo.is_class_like(c)).filter(|c| {
            c.qualified_name().rsplit_once_cc().is_some_and(|(owner, _)| *owner == **caller_qname)
        }).last());
    }
    if lex_cls.is_none() {
        if let Some(list) = syms_by_file_name.get(&(*file_id, clean_type)) {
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
            file_imp_binds.and_then(|m| m.get(clean_type))
        {
            let lookup_name = orig_name.as_deref().unwrap_or(clean_type);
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
                    clean_type,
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

    if lex_cls.is_none() && src_file.language == Language::Cpp {
        lex_cls = cx.cpp_class_named(clean_type);
    }
    if lex_cls.is_none() && src_file.language == Language::Kotlin && !type_name.contains('.') {
        lex_cls = cx.kotlin_class_named(clean_type);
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
            .get(clean_type)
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
    lex_cls
}

/// A member of the class that the receiver has.
pub(super) fn in_class<'a>(
    cx: &Call<'_, 'a>,
    cls: &ResolverSymbol,
    clean_type: &str,
    ty_src: TySource,
    found: &mut Found<'a>,
    barrel_cache: &mut BarrelCache,
) {
    let &Call { file, ref callee_name, .. } = cx;
    let &File { repo, src_file, .. } = file;
    let &Repo { methods_by_class_id, .. } = repo;
    found.dispatch_class_id = Some(cls.id);
    if let Some(mlist) =
        methods_by_class_id.get(&(cls.id, callee_name.as_str()))
    {
        let mut matched: Vec<&ResolverSymbol> = mlist
            .iter()
            .copied()
            .filter(|dst| {
                !cx.closed_here(dst) && cx.takes(dst)
            })
            .collect();
        // Rust: a type's own `arg` comes before the one that it has for a trait, which is never `pub`.
        let is_own = |m: &&ResolverSymbol| m.exported || m.is_pub_vis();
        if src_file.language == Language::Rust && matched.iter().any(is_own) {
            matched.retain(is_own);
        }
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
                if cx.few_fit(&matched) {
                    found.java_overloads = matched;
                }
            }
        } else if src_file.language == Language::CSharp && matched.len() > 1 {
            // The argument count alone does not tell which overload is called.
            if cx.few_fit(&matched) {
                found.resolved.extend(matched.into_iter().map(|dst| (dst, 0.6, "overload_ambiguous")));
            }
        } else {
            for dst in matched {
                found.resolved.push((dst, 0.96, "typed_recv_scoped"));
            }
        }
    }
    in_other_files(cx, cls, clean_type, found);
    // Walk ONLY this exact class's resolved base `sym_id`s (never another file's `Model`!)
    if found.resolved.is_empty() && !found.java_own_overloads {
        let needs_trait = src_file.language == Language::Rust && cls.kind != SymbolKind::Trait;
        for dst in repo.resolve_method_in_base_ids(cls.id, callee_name, |m| cx.takes(m)) {
            if !needs_trait || cx.sees_method(dst, true, barrel_cache) {
                found.resolved.push((dst, 0.92, "typed_recv_inherited"));
            }
        }
    }
    if found.resolved.is_empty() && src_file.language == Language::Kotlin {
        let extensions = cx.kotlin_extensions_for(cls);
        found.resolved.extend(extensions.into_iter().map(|dst| (dst, 0.92, "typed_recv_inherited")));
    }
    in_implementations(cx, cls, found);
    in_rust_traits(cx, found, barrel_cache);
    // The class has the member but the rules above could not pick it, or a library base
    // may have it: the search ends here. A class without the member is only half known
    // (another variable of that name has the type, or the parser does not see the
    // member), so the rules by name still run and their links are guesses.
    if found.resolved.is_empty() && ty_src != TySource::Guess {
        found.member_missing = true;
        found.has_known_external_type |= repo.library_below.contains(&cls.id)
            || repo.has_member(cls.id, callee_name.as_str(), src_file.language);
    }
}

/// The part of a class that is in another file: `impl` blocks, extensions, partial classes.
fn in_other_files<'a>(
    cx: &Call<'_, 'a>,
    cls: &ResolverSymbol,
    clean_type: &str,
    found: &mut Found<'a>,
) {
    let &Call { file, ref callee_name, .. } = cx;
    let &File { repo, src_file, .. } = file;
    let &Repo { file_by_id, syms_by_type_method, rust_ws, .. } = repo;
    // Allow split-file `impl Type` / C++ header+source / C# partial / Ruby / Kotlin / Swift extension methods
    if found.resolved.is_empty()
        && type_spans_files(src_file.language)
    {
        if let Some(list) =
            syms_by_type_method.get(&(clean_type, callee_name.as_str()))
        {
            let cls_path = file_by_id
                .get(&cls.file_id)
                .map(|f| f.path.as_str())
                .unwrap_or("");
            // Rust: an `enum Source` has nothing of the `trait Source` of another file.
            let of_trait = |s: &ResolverSymbol| {
                let owner = s.qualified_name().rsplit_once_cc().and_then(|(owner, _)| repo.sym_by_file_qname.get(&(s.file_id, owner)));
                cls.kind != SymbolKind::Trait && owner.is_some_and(|owner| owner.kind == SymbolKind::Trait)
            };
            let mut same_scope: Vec<&&ResolverSymbol> = list
                .iter()
                .filter(|s| {
                    let sp = file_by_id
                        .get(&s.file_id)
                        .map(|f| f.path.as_str())
                        .unwrap_or("");
                    !(src_file.language == Language::Rust && of_trait(s))
                        && cx.file.extension_visible(s)
                        && cx.fits_args(s)
                        && cx.takes_types(s)
                        && (s.file_id == cls.file_id
                            || (src_file.language == Language::Rust
                                && rust_ws.crate_prefix_of(sp)
                                    == rust_ws.crate_prefix_of(cls_path))
                            // A local trait implemented for a foreign type
                            // (`impl PackageIdSpecQuery for PackageIdSpec`
                            // in the caller's crate).
                            || (src_file.language == Language::Rust
                                && rust_ws.same_target_or_lib(sp, &src_file.path))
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
            // Kotlin: a private extension of the caller's own class comes first.
            if src_file.language == Language::Kotlin && same_scope.iter().any(|s| s.file_private) {
                same_scope.retain(|s| s.file_private);
            }
            cx.kotlin_closest(&mut same_scope, |s| s);
            if !same_scope.is_empty() && few(&same_scope) {
                for dst in same_scope {
                    found.resolved.push((*dst, 0.94, "typed_recv_scoped"));
                }
            }
        }
    }
}

/// A member of an interface: the classes that implement it.
pub(super) fn in_implementations<'a>(cx: &Call<'_, 'a>, cls: &ResolverSymbol, found: &mut Found<'a>) {
    let src_file = cx.file.src_file;
    // For TypeScript/JS interfaces (`private readonly routesResolver: Resolver`),
    // interfaces don't have concrete `method_definition` bodies: dispatch to
    // implementing classes (`RoutesResolver implements Resolver`) via `resolved_subs_by_sym_id`!
    // Not for a Java static method (`IOIterator.adapt(it)`): no implementation
    // inherits it.
    let java_static = !found.java_overloads.is_empty() && found.java_overloads.iter().all(|m| m.is_static());
    // A class of C++ without the member anywhere, but classes below it have it: a pure virtual one.
    let abstract_cpp = src_file.language == Language::Cpp && matches!(cls.kind, SymbolKind::Class | SymbolKind::Struct);
    if found.resolved.is_empty() && (cls.kind == SymbolKind::Interface || abstract_cpp) && !java_static {
        let mut impl_hits = members_below(cx, cls.id, false);
        impl_hits.retain(|dst| cx.sees(dst));
        if impl_hits.len() <= 6 {
            for dst in impl_hits.into_iter().filter(|dst| cx.takes(dst)) {
                found.resolved.push((dst, 0.86, "interface_impl_method"));
            }
        }
    }
}

/// The members of that name in the classes below `class`, or that these have from another base.
fn members_below<'a>(cx: &Call<'_, 'a>, class: i64, or_inherited: bool) -> Vec<&'a ResolverSymbol> {
    let &Call { file, ref callee_name, src_sym_id, .. } = cx;
    let &File { repo, src_file, .. } = file;
    let mut members: Vec<&ResolverSymbol> = Vec::new();
    let mut classes = vec![(class, 0)];
    let mut at = 0;
    while let Some(&(above, depth)) = classes.get(at) {
        at += 1;
        for &below in repo.resolved_subs_by_sym_id.get(&above).into_iter().flatten().filter(|_| depth < 4) {
            if classes.iter().any(|(seen, _)| *seen == below) {
                continue;
            }
            classes.push((below, depth + 1));
            let own = repo.methods_by_class_id.get(&(below, callee_name.as_str())).cloned();
            let named = own.or_else(|| or_inherited.then(|| repo.resolve_method_in_base_ids(below, callee_name, |_| true)));
            for dst in named.into_iter().flatten().filter(|dst| Some(dst.id) != src_sym_id) {
                let fits = repo.file_by_id.get(&dst.file_id).is_some_and(|file| languages_compatible(src_file.language, file.language));
                if fits && !members.iter().any(|seen| seen.id == dst.id) {
                    members.push(dst);
                }
            }
        }
    }
    members
}

/// Python, JS, PHP, Ruby: `self.on_open()` in a class that does not have it. The classes below it do,
/// or another base of theirs.
pub(super) fn on_self_below<'a>(cx: &Call<'_, 'a>, found: &mut Found<'a>) {
    let language = cx.file.src_file.language;
    let is_dynamic = matches!(language, Language::Python | Language::Php | Language::Ruby) || language.is_js();
    let Some(class) = found.dispatch_class_id.filter(|_| is_dynamic && found.resolved.is_empty() && found.is_self_recv_call && found.super_of.is_none()) else {
        return;
    };
    if cx.file.repo.has_member(class, cx.callee_name.as_str(), language) {
        return;
    }
    let mut members = members_below(cx, class, true);
    found.member_is_below = !members.is_empty();
    members.retain(|dst| cx.sees(dst));
    found.overrides_left_out = members.len() > 6;
    if members.len() <= 6 {
        found.resolved.extend(members.into_iter().map(|dst| (dst, 0.78, "self_method_below")));
    }
}

/// Rust: a member of the type that the receiver points to: `impl Deref for Unit { type Target = UnitInner; }`.
pub(super) fn behind_pointer<'a>(cx: &Call<'_, 'a>, found: &mut Found<'a>) {
    let repo = cx.file.repo;
    let Some(class) = found.dispatch_class_id.filter(|_| found.resolved.is_empty()).and_then(|id| repo.sym_by_id.get(&id)) else {
        return;
    };
    if repo.has_member(class.id, cx.callee_name.as_str(), Language::Rust) {
        return;
    }
    for &to in cx.file.recv_types.above(class.name()).iter() {
        let near = repo.syms_by_file_name.get(&(class.file_id, to)).into_iter().flatten().copied().find(|s| repo.is_class_like(s));
        let Some(to) = near.or_else(|| cx.file.only_class_named(to)) else { return };
        let members = repo.methods_by_class_id.get(&(to.id, cx.callee_name.as_str())).into_iter().flatten();
        found.resolved.extend(members.filter(|m| !cx.closed_here(m)).map(|m| (*m, 0.92, "typed_recv_inherited")));
        if !found.resolved.is_empty() {
            return;
        }
    }
}

impl<'a> Repo<'a> {
    /// Rust: the traits of the repo with a method `name` that a type has, each with the file of its `impl`.
    pub(super) fn traits_with<'n>(&'n self, ty: &'n str, name: &'n str) -> impl Iterator<Item = (i64, &'a ResolverSymbol)> + use<'n, 'a> {
        let short = ty.rsplit_cc().next().unwrap_or(ty);
        let rows = self.class_bases.get(short).into_iter().flatten().filter(move |(_, of, _)| *of == ty);
        rows.flat_map(move |(file, _, traits)| {
            let named = traits.iter().flat_map(|of| self.syms_by_name.get(*of).into_iter().flatten().copied());
            let has_it = move |of: &&ResolverSymbol| of.kind == SymbolKind::Trait && self.methods_by_class_id.contains_key(&(of.id, name));
            named.filter(has_it).map(|of| (*file, of))
        })
    }
}

impl<'a> Call<'_, 'a> {
    /// Rust: a type of a library has from the repo only the methods of the traits that the file sees, and none that it has
    /// itself. So does one that a macro of the repo declares, whose own methods are in an `impl` without a trait.
    fn keep_traits_in_scope(&self, ty: &str, found: &mut Found<'a>, barrel_cache: &mut BarrelCache) {
        let &File { repo, src_file, known_class_names, .. } = self.file;
        if src_file.language != Language::Rust || found.resolved.is_empty() || known_class_names.contains(ty) {
            return;
        }
        let own = format!("{}{}", crate::parser::RUST_OWN, self.callee_name.as_str());
        let has_it = repo.field_type_by_owner.contains_key(&(ty, own.as_str()));
        found.resolved.retain(|(method, ..)| self.sees_method(method, !has_it, barrel_cache));
    }

    /// Rust: whether the file sees the trait that declares a method, or that gives it to a type. Without `or_trait` only a
    /// method of the type itself counts.
    fn sees_method(&self, method: &ResolverSymbol, or_trait: bool, barrel_cache: &mut BarrelCache) -> bool {
        let repo = self.file.repo;
        let Some((owner, name)) = method.qualified_name().rsplit_once_cc() else { return false };
        if let Some(of) = repo.sym_by_file_qname.get(&(method.file_id, owner)) {
            return of.kind != SymbolKind::Trait || or_trait && self.sees_trait(of, barrel_cache);
        }
        let mut traits = repo.traits_with(owner, name).filter(|(file, _)| *file == method.file_id).map(|(_, of)| of).peekable();
        let is_own = method.exported || method.is_pub_vis() || traits.peek().is_none();
        is_own || or_trait && traits.any(|of| self.sees_trait(of, barrel_cache))
    }

    fn sees_trait(&self, of: &ResolverSymbol, barrel_cache: &mut BarrelCache) -> bool {
        let &File { repo, file_id, file_imports, .. } = self.file;
        let &Repo { syms_by_file_name, star_imported_files, barrel_star, barrel_named, .. } = repo;
        let mut stars = star_imported_files.get(file_id).into_iter().flatten();
        of.file_id == *file_id
            || file_imports.is_some_and(|files| files.contains(&of.file_id))
            || stars.any(|star| {
                let found = resolve_through_barrels(*star, of.name(), syms_by_file_name, barrel_star, barrel_named, barrel_cache);
                found.is_some_and(|(_, id)| id == of.id)
            })
    }
}

/// Rust: a default method of a trait in scope.
fn in_rust_traits<'a>(cx: &Call<'_, 'a>, found: &mut Found<'a>, barrel_cache: &mut BarrelCache) {
    let &Call { file, ref callee_name, arg_count, .. } = cx;
    let &File { repo, src_file, file_id, file_imp_binds, .. } = file;
    let &Repo {
        sym_by_file_qname, syms_by_file_name, syms_by_type_method, star_imported_files,
        barrel_star, barrel_named,
        ..
    } = repo;
    // Rust: a method the type does not declare itself is a default method of a
    // trait, and the language only allows the call when that trait is in scope:
    // imported by name, or declared in this file or a glob-imported one.
    if found.resolved.is_empty() && src_file.language == Language::Rust {
        let is_trait_method = |m: &ResolverSymbol| {
            m.qualified_name().rsplit_once_cc().is_some_and(|(owner, _)| {
                sym_by_file_qname
                    .get(&(m.file_id, owner))
                    .is_some_and(|o| o.kind == SymbolKind::Trait)
            }) && !m.is_abstract && arg_count.map_or(true, |k| m.matches_arity(k))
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
}

/// A member of a type of which only the name is known.
pub(super) fn in_types_named<'a>(cx: &Call<'_, 'a>, clean_type: &str, found: &mut Found<'a>) {
    let &Call { file, ref callee_name, arg_count, src_is_test, .. } = cx;
    let &File { repo, src_file, file_id, file_imports, .. } = file;
    let &Repo { file_by_id, syms_by_type_method, class_bases, rust_ws, .. } = repo;
    let supertypes_by_class = file.supertypes_by_class;
    if let Some(list) =
        syms_by_type_method.get(&(clean_type, callee_name.as_str()))
    {
        let list: Vec<&ResolverSymbol> = list.iter().copied().filter(|s| !cx.closed_here(s) && cx.takes(s)).collect();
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
            // TypeScript: of a class and a `type` with this name in other files, the class has the code.
            if src_file.language.is_js() && prod_list.iter().any(|s| !s.is_abstract) {
                prod_list.retain(|s| !s.is_abstract);
            }
            let exported_prod: Vec<&&ResolverSymbol> = prod_list
                .iter()
                .copied()
                .filter(|s| s.exported)
                .collect();
            let chosen: &[&&ResolverSymbol] =
                if !exported_prod.is_empty() && few(&exported_prod) {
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
            // `Policy.Handle<X>()` fits a method of `Policy` and one of `Policy<T>`.
            let sure = src_file.language != Language::CSharp || chosen.len() < 2;
            if !chosen.is_empty() && few(chosen) {
                let (weight, rule) = if sure { (0.88, "typed_recv_global") } else { (0.6, "overload_ambiguous") };
                for dst in chosen {
                    found.resolved.push((**dst, weight, rule));
                }
            } else if few(&all_list) && src_file.language != Language::Rust {
                for dst in all_list {
                    found.resolved.push((*dst, 0.88, "typed_recv_global"));
                }
            }
        }
    }
    let named = repo.ts_path_members.get(&(clean_type, callee_name.as_str())).copied().flatten();
    if let Some(function) = named.filter(|_| found.resolved.is_empty() && src_file.language.is_js()) {
        found.resolved.push((function, 0.88, "typed_recv_global"));
    }
    // Also traverse embedded structs / superclasses (`s.BaseMethod()`, `child.inherited()`)
    if found.resolved.is_empty() {
        for dst in resolve_in_ancestors(
            clean_type,
            callee_name,
            *file_id,
            file_imports,
            &supertypes_by_class,
            &class_bases,
            &syms_by_type_method,
            &file_by_id,
            |m| cx.takes(m),
        ) {
            found.resolved.push((dst, 0.92, "typed_recv_inherited"));
        }
    }
}

/// Swift: `Failure.notFound(name)` makes a value of an enum. The lookups of members skip the cases,
/// which are fields.
pub(super) fn on_enum_case<'a>(
    cx: &Call<'_, 'a>,
    clean_type: &str,
    lex_cls: Option<&ResolverSymbol>,
    found: &mut Found<'a>,
) {
    let &Call { file, ref callee_name, .. } = cx;
    let &File { repo, file_id, .. } = file;
    let &Repo { swift_enum_cases, swift_targets, .. } = repo;
    if !found.resolved.is_empty() || !cx.names_type() {
        return;
    }
    let mut cases: Vec<&ResolverSymbol> = swift_enum_cases
        .get(callee_name.as_str())
        .into_iter()
        .flatten()
        .copied()
        .filter(|s| {
            let owner = s.qualified_name().rsplit_once_cc().map_or("", |(owner, _)| owner);
            match lex_cls {
                Some(cls) => s.file_id == cls.file_id && owner == cls.qualified_name(),
                None => owner.rsplit_cc().next() == Some(clean_type),
            }
        })
        .collect();
    // Of two enums of one name, the one of the caller's module.
    let module = swift_targets.get(file_id);
    if cases.iter().any(|s| swift_targets.get(&s.file_id) == module) {
        cases.retain(|s| swift_targets.get(&s.file_id) == module);
    }
    if let [case] = cases.as_slice() {
        found.resolved.push((*case, 0.94, "typed_recv_scoped"));
        found.member_missing = false;
    }
}

/// Swift: a member from an extension that names the class by an alias, or that comes from a module
/// which the file does not import itself.
fn in_swift_extensions<'a>(cx: &Call<'_, 'a>, class: &ResolverSymbol, found: &mut Found<'a>) {
    let &File { repo, src_file, file_id, .. } = cx.file;
    let &Repo { syms_by_name, syms_by_type_method, swift_targets, swift_alias_names, .. } = repo;
    if src_file.language != Language::Swift {
        return;
    }
    let mut members: Vec<&ResolverSymbol> = Vec::new();
    for name in swift_alias_names.get(class.name()).into_iter().flatten().copied().chain([class.name()]) {
        // `extension Diagnostic` in a module with its own `Diagnostic` is about that one.
        let is_other = |member: &ResolverSymbol| {
            let module = swift_targets.get(&member.file_id);
            let mut classes = syms_by_name.get(name).into_iter().flatten().filter(|s| repo.is_class_like(s));
            classes.any(|s| s.id != class.id && swift_targets.get(&s.file_id) == module)
        };
        let hits = syms_by_type_method.get(&(name, cx.callee_name.as_str())).into_iter().flatten().copied();
        let is_seen = |s: &&ResolverSymbol| swift_targets.contains_key(&s.file_id) && (!s.file_private || s.file_id == *file_id);
        members.extend(hits.filter(is_seen).filter(|s| !is_other(s)));
    }
    if !members.is_empty() && few(&members) {
        found.resolved.extend(members.into_iter().map(|member| (member, 0.88, "typed_recv_global")));
        found.member_missing = false;
        found.has_known_external_type = false;
    }
}

/// Swift: whether the library type has such a member itself (`list.sorted()`).
pub(super) fn is_swift_library_call(cx: &Call, class: &str) -> bool {
    cx.file.src_file.language == Language::Swift
        && (is_swift_library_type(class) || class == "Set")
        && crate::swift_args::is_library_call(&cx.callee_name, cx.call_labels)
}

/// Swift: `extension StringProtocol { func wrapped() }` for a `String`, and the members of a protocol of
/// the repo after `extension String: Provider`.
pub(super) fn in_swift_library_protocols<'a>(cx: &Call<'_, 'a>, class: &str, found: &mut Found<'a>) {
    if cx.file.src_file.language != Language::Swift {
        return;
    }
    let protocols: &[&str] = match class {
        "String" => &["StringProtocol", "Collection", "Sequence", "BidirectionalCollection", "RangeReplaceableCollection"],
        "Array" => &[
            "Collection",
            "Sequence",
            "BidirectionalCollection",
            "RandomAccessCollection",
            "MutableCollection",
            "RangeReplaceableCollection",
        ],
        "Dictionary" | "Set" => &["Collection", "Sequence"],
        _ => &[],
    };
    let &Repo { swift_outside_bases, syms_by_type_method, .. } = cx.file.repo;
    let supertypes_by_class = cx.file.supertypes_by_class;
    let mut protocols = protocols.to_vec();
    protocols.extend(swift_outside_bases.get(class).into_iter().flatten().map(String::as_str));
    let mut at = 0;
    while let Some(protocol) = protocols.get(at).filter(|_| at < 32) {
        for above in supertypes_by_class.get(protocol).into_iter().flatten() {
            if !protocols.contains(above) {
                protocols.push(above);
            }
        }
        at += 1;
    }
    let name = cx.callee_name.as_str();
    let members = protocols.iter().filter_map(|on| syms_by_type_method.get(&(*on, name))).flatten().copied();
    let mut members: Vec<&ResolverSymbol> = members.filter(|s| !s.file_private || s.file_id == *cx.file.file_id).collect();
    if members.iter().any(|member| cx.file.extension_visible(member)) {
        members.retain(|member| cx.file.extension_visible(member));
    }
    if few(&members) {
        found.resolved.extend(members.into_iter().map(|member| (member, 0.92, "typed_recv_inherited")));
    }
}

impl<'a> Call<'_, 'a> {
    /// C#: the one class with this name and so many type parameters, `Policy<TResult>` or `Policy`.
    fn csharp_class_named(&self, name: &str, type_params: u8) -> Option<&'a ResolverSymbol> {
        let repo = self.file.repo;
        let partial = repo.methods_by_class_id.partial();
        let mut classes = repo.syms_by_name.get(name)?.to_vec();
        classes.retain(|class| {
            repo.is_class_like(class)
                && class.type_param_count() == type_params
                && partial.main_part(class.id) == class.id
                && repo.file_by_id.get(&class.file_id).is_some_and(|f| f.language == Language::CSharp)
        });
        keep_nearest_namespace_csharp(&mut classes, *self.file.file_id, repo.declared);
        if let [class] = classes.as_slice() { Some(*class) } else { None }
    }
}

/// C#: an extension method of the type, its bases or its interfaces.
fn csharp_extension_of<'a>(
    cx: &Call<'_, 'a>,
    clean_type: &str,
    lex_cls: Option<&ResolverSymbol>,
    found: &mut Found<'a>,
) {
    let &Call { file, ref callee_name, .. } = cx;
    let &File { repo, src_file, .. } = file;
    let &Repo {
        sym_by_id, syms_by_file_name, resolved_bases_by_sym_id,
        csharp_ext_methods,
        ..
    } = repo;
    let supertypes_by_class = file.supertypes_by_class;
    // Q3.4: C# extension methods (`static R M(this TargetType x, ...)`) on `clean_type`
    // or any of its base classes / implemented interfaces.
    if found.resolved.is_empty()
        && src_file.language == Language::CSharp
        && !csharp_ext_methods.is_empty()
    {
        // With how many type arguments, where that is known.
        let mut ext_targets: Vec<(&str, Option<u8>)> = vec![(clean_type, found.type_args)];
        if let Some(cls) = lex_cls.filter(|cls| resolved_bases_by_sym_id.contains_key(&cls.id)) {
            let mut classes: Vec<(i64, usize)> = vec![(cls.id, 0)];
            let mut at = 0;
            while let Some(&(cid, d)) = classes.get(at) {
                at += 1;
                if d >= 4 {
                    continue;
                }
                if let Some(bases) = resolved_bases_by_sym_id.get(&cid) {
                    for &bid in bases {
                        if !classes.iter().any(|(id, _)| *id == bid) {
                            if let Some(bs) = sym_by_id.get(&bid) {
                                let base = (bs.name(), Some(bs.type_param_count()));
                                if !ext_targets.contains(&base) {
                                    ext_targets.push(base);
                                }
                            }
                            classes.push((bid, d + 1));
                        }
                    }
                }
            }
        }
        if let Some(sups) = supertypes_by_class.get(clean_type) {
            for sup in sups {
                if !ext_targets.iter().any(|(known, _)| known == sup) {
                    ext_targets.push((*sup, None));
                }
            }
        }
        for (target_ty, known_args) in ext_targets {
            if let Some(hits) =
                csharp_ext_methods.get(&(target_ty, callee_name.as_str()))
            {
                for &(ext_fid, ext_owner, type_args) in hits {
                    if known_args.is_some_and(|known| known != type_args) {
                        continue;
                    }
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
                                && cx.extension_takes(dst)
                                && !found.resolved.iter().any(|(r, _, _)| r.id == dst.id)
                            {
                                found.resolved.push((*dst, 0.90, "csharp_ext_method"));
                                found.has_known_external_type = false;
                                found.member_missing = false;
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
}
