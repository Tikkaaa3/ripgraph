//! Calls by name: the order of the rules, and what comes out of them.

use super::*;

/// What the rules have found out about a call so far.
#[derive(Default)]
pub(super) struct Found<'a> {
    /// The declarations it can reach, with the weight and the rule of each link.
    pub(super) resolved: Vec<(&'a ResolverSymbol, f64, &'static str)>,
    pub(super) is_self_recv_call: bool,
    pub(super) has_known_external_type: bool,
    /// The veto above came only from a receiver typed by its name alone (a field of the same
    /// name elsewhere): it still blocks the guessing fallbacks, but not a method name that is
    /// unique in the repo (`cmd.assert_exit_code(2)` where some struct has `cmd: Command`).
    pub(super) external_type_is_guess: bool,
    /// A local object literal or function, not a library type.
    pub(super) local_object: bool,
    /// The unknown type may be something of the repo after all (see `names_library_type`).
    pub(super) external_type_unproven: bool,
    pub(super) type_from_receiver: std::cell::Cell<bool>,
    /// Every step of the path to the receiver has a known type.
    pub(super) type_by_path: std::cell::Cell<bool>,
    /// Java same-arity overloads of the receiver's class (at most three), linked as ambiguous
    /// when no other tier resolves the call.
    pub(super) java_overloads: Vec<&'a ResolverSymbol>,
    pub(super) java_own_overloads: bool,
    /// Receiver is `@member:<T>` (`const env = server.environments.ssr`, `server: T`): a property
    /// value of a `T`. Typed and field-inference tiers still apply (`const c = runner.hmrClient` ->
    /// `HMRClient`); the untyped guess from imported files is dropped when it would pick a method of
    /// `T` itself (a property of a `ViteDevServer` is not a `ViteDevServer`).
    pub(super) recv_member_root: Option<String>,
    /// Track the static receiver type `T` (exact `sym_id` when lexically resolved, plus short name)
    /// so inherited method lookup and polymorphic override dispatch stay strictly scoped to `T`!
    pub(super) dispatch_type: Option<String>,
    pub(super) dispatch_class_id: Option<i64>,
    /// The receiver's type is declared: it does not come from a name alone.
    pub(super) type_is_declared: bool,
    /// The receiver has the type of a property or method of that name, which may be that of
    /// another class.
    pub(super) type_by_name: bool,
    /// C#: the whole type of the receiver, `Policy<int>`, and how many type arguments it has, when
    /// that is known.
    pub(super) csharp_type: Option<String>,
    pub(super) type_args: Option<u8>,
    /// The class of the receiver is in the repo, and no rule found the member in it.
    pub(super) member_missing: bool,
    /// The class of a `super.save()`.
    pub(super) super_of: Option<i64>,
    /// The class of a call on `self` does not have the member, but classes below it do.
    pub(super) member_is_below: bool,
    /// More overrides, or C# extension methods that fit, than are linked.
    pub(super) overrides_left_out: bool,
    /// Go: the receiver is an interface of the repo. Which types have its methods is not known.
    pub(super) on_go_interface: bool,
    /// Go: the call is on a value, not on a package, though its type is not known.
    pub(super) is_go_value: bool,
}

/// Links a call by name, on a receiver or without one: `x.m()`, `T::m()`, `m()`.
pub(super) fn link_call<'c>(
    cx: &Call<'c, '_>,
    kt_last_resolved: &mut HashMap<&'c str, Vec<i64>>,
    barrel_cache: &mut BarrelCache,
    edges: &mut Vec<ResolvedEdge>,
    results: &mut CallResults,
) {
    let language = cx.file.src_file.language;
    let known = cx.file.call_links.borrow_mut().remove(&cx.number);
    let (ended, mut found) = known.unwrap_or_else(|| {
        let mut found = Found::default();
        // A Kotlin infix call is resolved only by the extension tier.
        let ended = if cx.kt_infix { None } else { cx.find(&mut found, barrel_cache) };
        (ended, found)
    });
    let ends = ended.is_some();
    // Not where `new` is an attribute of the class.
    if (ends || found.resolved.iter().all(|(s, ..)| s.kind == SymbolKind::Method)) && link_ruby_new_of_self(cx, &found.resolved, edges) && found.resolved.is_empty() {
        return;
    }
    if let Some(result) = ended {
        results.set(result);
        return;
    }
    ruby_class_body_self(cx, &mut found);
    python_callable_instance(cx, &mut found, barrel_cache);
    if let Some(result) = kotlin_extensions(cx, kt_last_resolved, &mut found) {
        results.set(result);
        return;
    }
    if language == Language::Kotlin && found.resolved.is_empty() && cx.receiver.is_none() && !cx.kt_infix {
        if let Some(result) = cx.kotlin_scope_links(&mut found) {
            results.set(result);
            return;
        }
    }
    on_self_below(cx, &mut found);
    if language == Language::Rust {
        behind_pointer(cx, &mut found);
    }
    by_unique_name(cx, &mut found);
    drop_library_names(cx, &mut found);
    if language == Language::Cpp {
        cx.cpp_other_overloads(&mut found);
        cx.cpp_constructors(&mut found);
    }
    add_overrides(cx, &mut found);
    if language == Language::Kotlin {
        cx.kotlin_extensions_next_to(&mut found);
    }
    narrow(cx, &mut found);
    // `Frame.Pong(text)`
    if language == Language::Kotlin {
        let made = found.resolved.iter().filter(|(s, ..)| s.kind == SymbolKind::Class && s.name() == cx.callee_name.as_str());
        let made: Vec<_> = made.flat_map(|(s, _, rule)| cx.kotlin_constructor_links(s, rule)).collect();
        found.resolved.extend(made);
    }
    if language == Language::Kotlin && !found.resolved.is_empty() {
        let mut fids: Vec<i64> = found.resolved.iter().map(|(d, _, _)| d.file_id).collect();
        fids.dedup();
        kt_last_resolved.insert(cx.callee_name.as_str(), fids);
    }
    found.resolved.retain(|(dst, ..)| !cx.leaves_out(dst));
    if found.resolved.is_empty() {
        results.set(why_no_link(cx, &found));
    } else if found.overrides_left_out {
        results.set(CallResult::Capped);
    } else if found.member_is_below {
        results.set(CallResult::Guessed);
    } else if found.member_missing && !(is_go_interface(cx, &found) && !another_class_has(cx, &found))
        || language == Language::Cpp && (is_by(&found, "same_file_method") || is_by(&found, "imported_file_method"))
        || (found.type_by_name || language.is_js() && is_by(&found, "imported_file_method")) && another_class_has_it(cx, &found)
    {
        results.set(CallResult::Guessed);
    }
    write_links(cx, &found, edges);
}

/// Go: whether the receiver is an interface, or a struct with one in it. Their methods are not indexed,
/// so it says nothing that this one was not found there.
fn is_go_interface(cx: &Call, found: &Found) -> bool {
    let &File { repo, src_file, .. } = cx.file;
    let name = cx.callee_name.as_str();
    let may_have = |class| repo.may_have_member(class, name, Language::Go) && !repo.has_member(class, name, Language::Go);
    src_file.language == Language::Go && found.dispatch_class_id.is_some_and(may_have)
}

/// Whether the call may be one of another class's method: the receiver is typed by its name alone, or by
/// nothing.
fn another_class_has_it(cx: &Call, found: &Found) -> bool {
    let callee_name = &cx.callee_name;
    // Objects are made with `new`: `$instance->__construct()` is rare and says nothing of other classes.
    if crate::store::is_constructor_name(callee_name)
        || !(is_by(found, "imported_file_method") || found.resolved.iter().any(|(_, _, why)| why.starts_with("typed_recv")))
    {
        return false;
    }
    another_class_has(cx, found)
}

/// Whether a class that is no relative of the linked ones has such a method too.
fn another_class_has(cx: &Call, found: &Found) -> bool {
    let &Call { file, ref callee_name, .. } = cx;
    let &File { repo, src_file, .. } = file;
    let class_of = |m: &ResolverSymbol| {
        let (owner, _) = m.qualified_name().rsplit_once_cc()?;
        repo.class_at(m.file_id, owner, m.start_line as usize).map(|c| c.id)
    };
    let linked: Vec<i64> =
        found.resolved.iter().filter_map(|(d, _, _)| class_of(d)).chain(found.dispatch_class_id).collect();
    let mut relatives = Relatives::default();
    repo.syms_by_name.get(callee_name.as_str()).into_iter().flatten().any(|m| {
        m.kind == SymbolKind::Method
            // A copy of the class in another source tree has the same name.
            && !found.resolved.iter().any(|(d, _, _)| d.qualified_name() == m.qualified_name())
            && repo.file_by_id.get(&m.file_id).is_some_and(|f| languages_compatible(src_file.language, f.language))
            && class_of(m).is_none_or(|class| !relatives.has(repo, &linked, class))
    })
}

/// The classes above and below some others. Each search ends at a class that is known to be one.
#[derive(Default)]
struct Relatives {
    above: Option<HashSet<i64>>,
    below: HashSet<i64>,
    path: Vec<i64>,
}

impl Relatives {
    fn has(&mut self, repo: &Repo, of: &[i64], class: i64) -> bool {
        let bases = |id: &i64| repo.resolved_bases_by_sym_id.get(id).into_iter().flatten();
        let (below, path) = (&mut self.below, &mut self.path);
        let above = self.above.get_or_insert_with(|| {
            below.extend(of);
            let mut above: HashSet<i64> = of.iter().copied().collect();
            path.clear();
            path.extend(of);
            while let Some(id) = path.pop() {
                path.extend(bases(&id).filter(|base| above.insert(**base)));
            }
            above
        });
        if above.contains(&class) {
            return true;
        }
        path.clear();
        path.push(class);
        let mut at = 0;
        while let Some(&id) = path.get(at) {
            if below.contains(&id) {
                below.insert(class);
                return true;
            }
            at += 1;
            for base in bases(&id) {
                if !path.contains(base) {
                    path.push(*base);
                }
            }
        }
        false
    }
}

/// Whether this rule gave one of the links. By `same_file_method` and `imported_file_method` nothing
/// is known of the receiver (`f.write()` in a template): the method was found because no other class
/// that the file sees has one of that name.
fn is_by(found: &Found, rule: &str) -> bool {
    found.resolved.iter().any(|(_, _, why)| *why == rule)
}

/// The result of a call that no rule could link.
pub(super) fn why_no_link(cx: &Call, found: &Found) -> CallResult {
    let &Call { file, ref callee_name, receiver, kt_infix, kt_lambdas, .. } = cx;
    let &File { repo, src_file, .. } = file;
    let &Repo { resolved_bases_by_sym_id, library_below, .. } = repo;
    let known_class_names = file.known_class_names;
    if found.overrides_left_out {
        CallResult::Capped
    } else if found.member_is_below {
        CallResult::MemberUnclear
    } else if found.local_object {
        CallResult::LocalValue
    } else if found.external_type_is_guess || found.external_type_unproven {
        CallResult::OutsideGuess
    } else if let Some(class) = found.super_of {
        let bases = resolved_bases_by_sym_id.get(&class).into_iter().flatten();
        if bases.into_iter().any(|&base| repo.may_have_member(base, callee_name.as_str(), src_file.language)) {
            CallResult::MemberUnclear
        } else if library_below.contains(&class) {
            CallResult::LibraryMember
        } else {
            CallResult::NoMember
        }
    } else if let Some(class) = found.dispatch_class_id.filter(|_| found.is_self_recv_call || found.has_known_external_type || found.member_missing || found.type_is_declared) {
        if repo.may_have_member(class, callee_name.as_str(), src_file.language) {
            CallResult::MemberUnclear
        } else if library_below.contains(&class) {
            CallResult::LibraryMember
        } else if found.type_is_declared {
            CallResult::NoMember
        } else {
            CallResult::UnclearType
        }
    } else if found.has_known_external_type {
        CallResult::Outside
    } else if let Some(ty) = found.dispatch_type.as_deref() {
        if known_class_names.contains(ty) { CallResult::UnclearType } else { CallResult::OutsideGuess }
    } else if found.is_go_value {
        CallResult::UnclearType
    } else if receiver.is_some() || kt_infix || kt_lambdas.into_iter().flat_map(lambdas_from).any(|(lambda, _)| !lambda.ends_with("/this")) {
        CallResult::NoType
    } else if src_file.language.is_c() && repo.has_c_function(callee_name.as_str()) {
        // The linker finds it wherever it is: one of the versions for several systems.
        CallResult::Capped
    } else if src_file.language == Language::Rust && cx.file.is_unsure("*") {
        CallResult::OutsideGuess
    } else {
        CallResult::NotVisible
    }
}

/// The links to what was found, and to the classes that the call names.
pub(super) fn write_links(cx: &Call, found: &Found, edges: &mut Vec<ResolvedEdge>) {
    let &Call { file, ref line, receiver, src_sym_id, src_is_test, owner_caller, .. } = cx;
    let &File { repo, src_file, file_id, .. } = file;
    let &Repo { file_by_id, sym_by_id, sym_by_file_qname, .. } = repo;
    let mut emitted_static_class_refs: HashSet<i64> = HashSet::new();
    for &(dst, weight, reason) in &found.resolved {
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
        if cx.names_type()
            && dst.kind == SymbolKind::Method
            && !dst.is_kt_constructor()
            && reason != "polymorphic_override"
            && src_file.language != Language::Swift
        {
            // In Kotlin the class of the `expect` member, when the call reaches the `actual` one too.
            let owner_cls: Option<&ResolverSymbol> = found.dispatch_class_id
                .filter(|_| src_file.language != Language::Kotlin || !dst.is_kt_expect())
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
