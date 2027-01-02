//! Calls on a receiver: `x.m()`, `T::m()`, `pkg.f()`.

use super::*;

/// The receiver of a call.
pub(super) struct Receiver<'c> {
    /// As the parser wrote it, without each `[]` of a Go element.
    pub(super) recv_raw: StrRef<'c>,
    /// Without `this.` and `self.` in front.
    pub(super) recv: &'c str,
    /// The last name: `store` in `self.app.store`.
    pub(super) recv_tail: &'c str,
    pub(super) is_super_recv: bool,
    /// Go `routes[i].M()`: how many `[i]` there are.
    pub(super) go_elements: usize,
}

impl<'c> Receiver<'c> {
    fn new(cx: &Call, recv_raw: StrRef<'c>) -> Self {
        let &Call { file, recv_is_call, .. } = cx;
        let &File { src_file, .. } = file;
        let list = if src_file.language == Language::Go { recv_raw.0.trim_end_lit("[]") } else { recv_raw.0 };
        let go_elements = (recv_raw.len() - list.len()) / 2;
        let recv_raw = StrRef(list);
        let recv = recv_raw
            .0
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
        // 2a: `self.method()`, `this.method()`, `cls.method()`, `super().method()`, C# `base.method()`,
        // PHP `parent::method()` / `static::method()`. In Ruby `super` is a call itself, and
        // `super.merge(x)` is one on its result.
        let is_super_recv = (recv_raw == "super" && src_file.language != Language::Ruby)
            || recv_raw.starts_with("super(")
            || (src_file.language == Language::CSharp && recv_raw == "base")
            || (src_file.language == Language::Php && recv_raw == "parent" && !recv_is_call);
        Self { recv_raw, recv, recv_tail, is_super_recv, go_elements }
    }
}

/// What `recv.callee(..)` calls: a module, a package, a type or an object of a known type.
/// The result when the search ends here: `None` leaves the call to the next rules.
pub(super) fn on_receiver<'c, 'a>(
    cx: &Call<'c, 'a>,
    recv_raw: StrRef<'c>,
    found: &mut Found<'a>,
    barrel_cache: &mut BarrelCache,
) -> Option<CallResult> {
    if let Some(namespace) = recv_raw.0.strip_prefix(crate::parser::PHP_NAMESPACE) {
        return cx.php_function_of(namespace, found);
    }
    let receiver = &Receiver::new(cx, recv_raw);
    if cx.recv_literal {
        // Its type is certain, so only what the repo adds to that type has such a member.
        found.dispatch_type = Some(recv_raw.0.to_string());
        in_types_named(cx, recv_raw.0, found);
        if found.resolved.is_empty() && !is_swift_library_call(cx, recv_raw.0) {
            in_swift_library_protocols(cx, recv_raw.0, found);
        }
        swift_library_extension(cx, receiver, found);
        csharp_extension(cx, receiver, found);
        found.has_known_external_type = found.resolved.is_empty();
        return None;
    }
    // C# `string.IsNullOrEmpty(s)`: a keyword is no variable, and the type it names is not the repo's.
    if cx.file.src_file.language == Language::CSharp && crate::parser::is_csharp_type_keyword(recv_raw.0) {
        return Some(CallResult::Outside);
    }
    if cx.file.src_file.language == Language::Go {
        let ended = on_go_package(cx, receiver, found);
        let ended = ended.or_else(|| if found.resolved.is_empty() { on_go_value(cx, receiver, found) } else { None });
        if ended.is_none() {
            by_name_nearby(cx, receiver, found);
        }
        return ended;
    }
    ruby_writer(cx, receiver, found);
    if let Some(ended) = on_cpp_namespace(cx, receiver, found) {
        return ended;
    }
    if let Some(ended) = on_kotlin_package(cx, receiver.recv_raw.0, found) {
        return ended;
    }
    on_own_class(cx, receiver, found);
    if let Some(result) = outside_import(cx, receiver, found) {
        return Some(result);
    }
    if let Some(result) = on_rust_path(cx, receiver, found, barrel_cache) {
        return Some(result);
    }
    if let Some(result) = on_swift_module(cx, receiver, found, barrel_cache) {
        return Some(result);
    }
    // `new App().first().load()` is no call on `App`, nor `app.store.load()` one on a module `store`.
    // For `makeLogger().info()` the import has the function, and what is in it.
    let has_steps = |path: &&str| path.contains('.') && has_paths(cx.file.src_file.language);
    let steps = cx.path.filter(|_| found.resolved.is_empty()).filter(has_steps);
    let owner = cx.owner_caller.rsplit_once_cc().map(|(owner, _)| owner);
    if steps.and_then(|path| cx.path_type(path, owner, 0)).is_none() {
        on_imported_name(cx, receiver, found, barrel_cache);
        on_static_member(cx, receiver, found);
    }
    if found.resolved.is_empty() {
        on_type(cx, receiver, found, barrel_cache);
    }
    if found.resolved.is_empty() {
        on_js_object_made(cx, receiver, found);
    }
    if found.resolved.is_empty() && !found.java_overloads.is_empty() {
        for dst in found.java_overloads.drain(..) {
            found.resolved.push((dst, 0.80, "overload_ambiguous"));
        }
    }
    swift_library_extension(cx, receiver, found);
    by_name_nearby(cx, receiver, found);
    csharp_extension(cx, receiver, found);
    // Swift `Outer.Inner(x: 1)` calls an initializer of the type.
    if cx.file.src_file.language == Language::Swift {
        for (class, weight, reason) in found.resolved.clone() {
            found.resolved.extend(cx.swift_inits(class, weight, reason));
        }
    }
    None
}

/// The languages whose receivers have the path to their value.
fn has_paths(language: Language) -> bool {
    language.is_js() || matches!(language, Language::Python | Language::Rust)
}

/// Ruby: `x.name = v`.
fn ruby_writer<'a>(cx: &Call<'_, 'a>, receiver: &Receiver, found: &mut Found<'a>) {
    let &Receiver { recv_tail, .. } = receiver;
    let &Call { file, ref callee_name, owner_caller, .. } = cx;
    let &File { repo, src_file, .. } = file;
    let &Repo { file_by_id, syms_by_type_method, .. } = repo;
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
}

/// `self.m()`, `super.m()`: a member of the class around the call or of its bases.
fn on_own_class<'a>(cx: &Call<'_, 'a>, receiver: &Receiver, found: &mut Found<'a>) {
    let &Receiver { recv_raw, is_super_recv, .. } = receiver;
    let &Call {
        file, ref callee_name, src_sym_id, src_is_test, owner_caller, anon_super,
        ..
    } = cx;
    let &File { repo, src_file, file_id, file_imports, .. } = file;
    let &Repo {
        file_by_id, sym_by_file_qname, syms_by_file_name, syms_by_type_method,
        class_bases, rust_ws,
        ..
    } = repo;
    let supertypes_by_class = file.supertypes_by_class;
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
            let self_cls = repo.class_at(*file_id, owner, cx.line)
                .filter(|s| repo.is_class_like(s))
                .or_else(|| cx.cpp_class_outside());
            if src_file.language == Language::Cpp {
                cx.cpp_own_members(found);
            }
            if let Some(cls) = self_cls {
                found.dispatch_class_id = Some(cls.id);
            }
            let candidate_qname_colon = format!("{}::{}", owner, callee_name);
            let candidate_qname_dot = format!("{}.{}", owner, callee_name);
            // C#: from every part of a partial class.
            if let Some(cls) = self_cls.filter(|_| src_file.language == Language::CSharp) {
                let own = repo.methods_by_class_id.get(&(cls.id, callee_name.as_str())).into_iter().flatten();
                found.resolved.extend(own.copied().filter(|m| cx.takes(m)).map(|m| (m, 0.96, "self_method")));
            }
            // Every same-file overload: Swift picks by argument labels below. Rust: every version of
            // a method (`#[cfg(windows)]`).
            if found.resolved.is_empty() && matches!(
                src_file.language,
                Language::Java | Language::Kotlin | Language::CSharp | Language::Cpp | Language::Swift | Language::Rust
            ) {
                if let Some(list) = syms_by_file_name.get(&(*file_id, callee_name.as_str())) {
                    for dst in list {
                        if (dst.qualified_name() == candidate_qname_colon
                            || dst.qualified_name() == candidate_qname_dot)
                            && (src_file.language == Language::Swift && !cx.leaves_out(dst)
                                || cx.takes(dst))
                            && !dst.is_kt_ext()
                        {
                            found.resolved.push((*dst, 0.96, "self_method"));
                        }
                    }
                }
            }
            if found.resolved.is_empty() {
                if let Some(dst) = sym_by_file_qname.get(&(*file_id, candidate_qname_colon.as_str()))
                    .or_else(|| sym_by_file_qname.get(&(*file_id, candidate_qname_dot.as_str())))
                    .filter(|dst| !cx.leaves_out(dst))
                {
                    found.resolved.push((*dst, 0.96, "self_method"));
                }
            }
            if found.resolved.is_empty() {
                // Split-file `impl MyType` / reopened class / extension blocks in languages that support them
                if type_spans_files(src_file.language) {
                    if let Some(list) = syms_by_type_method
                        .get(&(owner_short, callee_name.as_str()))
                    {
                        let src_crate = rust_crate_prefix(&src_file.path);
                        let same_lang: Vec<&&ResolverSymbol> = list
                            .iter()
                            .filter(|s| {
                                cx.file.extension_visible(s)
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
                        if !chosen.is_empty() && few(chosen) {
                            for dst in chosen {
                                found.resolved.push((**dst, 0.95, "split_impl_self_method"));
                            }
                        }
                    }
                }
                if found.resolved.is_empty() {
                    if let Some(cls) = self_cls {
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
                for dst in repo.resolve_method_in_base_ids(cls.id, callee_name, |m| cx.takes(m)) {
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
                    |m| cx.takes(m),
                ) {
                    found.resolved.push((dst, 0.95, "super_method"));
                }
            }
        }
    }

    // Only the base has the method, never something of that name elsewhere.
    found.has_known_external_type |= anon_super == Some("");
}

/// Python, JavaScript: a name imported from something that is not in the repo.
/// The result when the search ends here: `None` leaves the call to the next rules.
fn outside_import<'a>(
    cx: &Call<'_, 'a>,
    receiver: &Receiver,
    found: &mut Found<'a>,
) -> Option<CallResult> {
    let &Receiver { recv_raw, recv_tail, is_super_recv, .. } = receiver;
    let &Call { file, .. } = cx;
    let &File { repo, src_file, file_id, file_imp_binds, .. } = file;
    let &Repo { ts_external_bindings, py_external_bindings, .. } = repo;
    // 2a-ter: Python unresolved / external module guard (`from unknown_pkg import schema; schema.int_schema()`):
    // when the receiver before the dot is an imported module/symbol whose target file could not be resolved
    // in the repo, leave the call unresolved instead of letting it fall through to Priority 2d/5 and match
    // an unrelated same-named function or method!
    if found.resolved.is_empty()
        && !is_super_recv
        && !found.is_self_recv_call
        && src_file.language == Language::Python
    {
        // `unittest.TextTestRunner().run()`
        let made = cx.path.and_then(|path| path.strip_suffix("()")).filter(|path| !path.contains('(') && recv_tail.starts_with(|c: char| c.is_ascii_uppercase()));
        let first_seg = made.unwrap_or(recv_raw.trim()).split('.').next().unwrap_or("");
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
        && src_file.language.is_js()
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
    None
}

/// Swift: a member that the repo adds to a library type.
fn swift_library_extension<'a>(cx: &Call<'_, 'a>, receiver: &Receiver, found: &mut Found<'a>) {
    let &Receiver { recv_tail, .. } = receiver;
    let &Call { file, ref callee_name, call_labels, src_sym_id, .. } = cx;
    let &File { repo, src_file, .. } = file;
    let &Repo { file_by_id, syms_by_name, swift_targets, swift_sigs, .. } = repo;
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
}

/// JS: `app.get()` for `const app = make()`: the `get` in the function `make`, of this file or an imported one.
fn on_js_object_made<'a>(cx: &Call<'_, 'a>, receiver: &Receiver, found: &mut Found<'a>) {
    let &Call { file, ref callee_name, .. } = cx;
    let &File { repo, src_file, file_id, file_imp_binds, .. } = file;
    if !src_file.language.is_js() {
        return;
    }
    let path = cx.path.or_else(|| cx.lookup_recv_bind(receiver.recv_raw.0)?.strip_prefix(crate::parser::VALUE_PATH));
    let Some(made_by) = path.and_then(|path| path.strip_suffix("()")).filter(|name| !name.contains(['.', '('])) else { return };
    let function = |file: i64, name: &str| repo.sym_by_file_qname.get(&(file, name)).filter(|s| s.kind == SymbolKind::Function);
    let imported = || file_imp_binds?.get(made_by).and_then(|(file, name)| function(file, name.unwrap_or(made_by)));
    let Some(make) = function(*file_id, made_by).or_else(imported) else { return };
    let is_in_it = |s: &&ResolverSymbol| {
        let inner = s.qualified_name().strip_prefix(make.qualified_name()).is_some_and(|rest| rest.starts_with("::"));
        inner && (s.kind == SymbolKind::Method || s.is_escaping_nested())
    };
    let named = |table: &SymsByFileName<'a>| table.get(&(make.file_id, callee_name.as_str())).into_iter().flatten().copied().filter(is_in_it).collect::<Vec<_>>();
    let mut members = named(repo.syms_by_file_name);
    members.extend(named(repo.escaping_by_file_name));
    if let [member] = members[..] {
        found.resolved.push((member, 0.92, "typed_recv_scoped"));
    }
}

/// A receiver of unknown type: a member of that name in this file or in an imported one.
fn by_name_nearby<'a>(cx: &Call<'_, 'a>, receiver: &Receiver, found: &mut Found<'a>) {
    let &Receiver { recv_raw, recv_tail, is_super_recv, .. } = receiver;
    let &Call { file, ref callee_name, src_sym_id, src_is_test, .. } = cx;
    let &File { repo, src_file, file_id, file_imp_binds, ignored_calls, .. } = file;
    let &Repo { file_by_id, syms_by_file_name, escaping_by_file_name, rust_ws, .. } = repo;
    // 2d: Receiver is unknown:
    //   (i) First check same-file methods (`zones.when(...)` inside `ics.rs` where `Zones::when`
    //       is defined in the same file — never creates cross-file cycles!).
    //   (ii) Then check imported files for matching methods.
    // NEVER run 2d for:
    //   - `self.`/`this.`/`super.` calls
    //   - explicit UpperCamelCase type receivers (`Box::new`, `Vec::new`, `Map::new`):
    //     if 2b/2c didn't find `Type::method`, it is an external type (stdlib/third-party),
    //     NEVER an unrelated `Workspace::new` or `DocumentEditor::new`!
    //   - names that many types share (`common_names`: `new`, `clone`, ...)
    //   - Rust dot-calls (`cx.new(...)`) targeting associated functions without a `self` receiver!
    let recv_tail_is_type = recv_tail
        .chars()
        .next()
        .map(|c| c.is_ascii_uppercase())
        .unwrap_or(false);
    let is_common_name = ignored_calls.contains(callee_name.as_str());
    let is_rust_dot_call = src_file.language == Language::Rust && !recv_raw.contains("::");
    // `crate::top()` is a function of a module, never the method of a type.
    let is_module = src_file.language == Language::Rust && crate::parser::is_rust_module_path(recv_raw.0);
    if found.resolved.is_empty()
        && !is_module
        && !is_super_recv
        && !found.is_self_recv_call
        && !recv_tail_is_type
        && !found.has_known_external_type
        && (!is_common_name
            || (src_file.language == Language::JavaScript && callee_name.as_str() == "clone"))
    {
        if let Some(list) = syms_by_file_name.get(&(*file_id, callee_name.as_str())) {
            let mut same_file_methods: Vec<&ResolverSymbol> = list
                .iter()
                .copied()
                .filter(|dst| {
                    Some(dst.id) != src_sym_id
                        && (dst.kind == SymbolKind::Method
                            // PHP `$x->f()` / `X::f()` never calls a plain function.
                            || (!matches!(src_file.language, Language::Rust | Language::Php)
                                && dst.kind == SymbolKind::Function))
                        && (!is_rust_dot_call || dst.has_rust_self_param())
                        && cx.can_hold_js_function(dst, recv_raw.0)
                })
                .collect();
            repo.without_cpp_overrides(src_file, &mut same_file_methods);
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
                    .filter(|dst| Some(dst.id) != src_sym_id && cx.can_have_js_object_of(dst, recv_tail))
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
        && !is_common_name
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
                        if is_module && dst.kind == SymbolKind::Method || dst.file_private && dst.file_id != *file_id {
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
                        imp_hits.extend(list.iter().copied().filter(|dst| cx.can_have_js_object_of(dst, recv_tail)));
                    }
                }
                // `session.submit()` with a `submit` given by an imported hook and one given by a fixture.
                if !imp_hits.iter().all(|dst| dst.is_test) {
                    imp_hits.retain(|dst| !dst.is_test);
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
            repo.without_cpp_overrides(src_file, &mut imp_hits);
            if imp_hits.len() == 2 && imp_hits.iter().any(|dst| cx.takes(dst)) {
                imp_hits.retain(|dst| cx.takes(dst));
            }
            if !imp_hits.is_empty() && at_most(1, &imp_hits) {
                // Unknown-receiver heuristic dot-call: keep below `cycles` 0.80 confidence gate
                found.resolved.extend(imp_hits.iter().map(|dst| (*dst, 0.72, "imported_file_method")));
            } else if imp_hits.len() == 2 {
                for dst in imp_hits {
                    found.resolved.push((dst, 0.65, "imported_file_method_multi"));
                }
            }
        }
    }
}

/// A C# library type that others can extend, as far as its name says: `IServiceCollection`, `Stream`.
/// Not `string` or `ReadOnlySpan`.
fn is_open_library_type(ty: &str) -> bool {
    ty.starts_with(|c: char| c.is_ascii_uppercase())
        && !matches!(
            ty,
            "Array" | "ReadOnlySpan" | "Span" | "ReadOnlyMemory" | "Memory" | "DateTime" | "DateTimeOffset" | "DateOnly"
                | "TimeOnly" | "TimeSpan" | "Guid" | "CancellationToken" | "KeyValuePair" | "Nullable" | "Type" | "Uri"
                | "String" | "StringBuilder" | "Int32" | "Int64" | "Boolean" | "Double" | "Decimal" | "Version"
        )
}

/// C#: an extension method, chosen by its parameters.
fn csharp_extension<'a>(cx: &Call<'_, 'a>, receiver: &Receiver, found: &mut Found<'a>) {
    let &Receiver { recv, is_super_recv, .. } = receiver;
    let &Call { file, ref callee_name, arg_count, src_is_test, .. } = cx;
    let &File { repo, src_file, .. } = file;
    let &Repo {
        file_by_id, syms_by_file_name, syms_by_type_method,
        csharp_ext_by_name,
        ..
    } = repo;
    let supertypes_by_class = file.supertypes_by_class;
    let known_class_names = file.known_class_names;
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
        && arg_count.is_some()
        && found.resolved.iter().all(|(d, _, why)| {
            !(if *why == "csharp_ext_method" { cx.extension_takes(d) } else { cx.takes(d) })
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
            // `services.AddCache()` of an `IServiceCollection`, where `services` is a `ServiceCollection`:
            // what a type from outside the repo extends is not known.
            let mut of_other_type: Vec<&ResolverSymbol> = Vec::new();
            let mut fits_type = cs_recv_ty_hint.is_some();
            for &(ext_fid, ext_owner, ext_ty, type_args) in exts {
                // A typed receiver takes extensions of its type, `object` or a type
                // parameter; a repo type (often guessed from a property name) also takes
                // extensions of a non-repo type, which its typed tier never tried.
                let mut is_other = false;
                if let Some(t) = cs_recv_ty_hint {
                    let generic = ext_ty.len() <= 2 && ext_ty.starts_with('T')
                        || ext_ty.len() > 1 && ext_ty.starts_with('T') && ext_ty[1..].starts_with(|c: char| c.is_ascii_uppercase());
                    let foreign = known_class_names.contains(t) && !known_class_names.contains(ext_ty);
                    let inherited = cs_hint_types.contains(&ext_ty);
                    is_other = !known_class_names.contains(t) && !known_class_names.contains(ext_ty) && is_open_library_type(ext_ty);
                    if !(is_other || ext_ty.eq_ignore_ascii_case(t) || ext_ty == "object" || generic || foreign || inherited) {
                        continue;
                    }
                    if ext_ty == t && found.type_args.is_some_and(|known| known != type_args) {
                        continue;
                    }
                    let fits = generic || inherited || ext_ty.eq_ignore_ascii_case(t) || ext_ty == "object";
                    is_other &= !fits;
                    fits_type &= fits || is_other;
                }
                let Some(list) = syms_by_file_name.get(&(ext_fid, callee_name.as_str())) else {
                    continue;
                };
                for dst in list {
                    let owner_ok = ext_owner.is_empty()
                        || dst.qualified_name().rsplit_once_cc().is_some_and(|(o, _)| {
                            o == ext_owner || o.rsplit_cc().next() == Some(ext_owner)
                        });
                    let list = if is_other { &mut of_other_type } else { &mut hits };
                    if owner_ok
                        && cx.extension_takes(dst)
                        && !list.iter().any(|h| h.id == dst.id)
                    {
                        list.push(*dst);
                    }
                }
            }
            let rule = if hits.is_empty() && !of_other_type.is_empty() { "csharp_ext_other_type" } else { "csharp_ext_untyped" };
            if hits.is_empty() {
                hits = of_other_type;
            }
            if hits.len() > 1 && !src_is_test {
                hits.retain(|d| !d.is_test && !file_by_id.get(&d.file_id).is_some_and(|f| f.is_test));
            }
            found.member_missing &= !fits_type || hits.is_empty();
            if hits.len() == 1 {
                found.resolved.push((hits[0], 0.75, rule));
            } else if hits.len() <= 3 {
                for dst in hits {
                    found.resolved.push((dst, 0.65, rule));
                }
            } else {
                found.overrides_left_out = true;
            }
        }
    }
}
