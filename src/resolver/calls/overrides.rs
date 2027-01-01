//! From the declarations a call names to those it can reach.

use super::*;

/// The overrides of one method, until there are too many.
#[derive(Default)]
struct Overrides<'a> {
    methods: Vec<&'a ResolverSymbol>,
    /// Java: the names of their files. A call reaches one copy of a class, so only overrides in files
    /// of other names count.
    files: Vec<&'a str>,
    /// How many are not Java.
    others: usize,
    most: usize,
}

impl<'a> Overrides<'a> {
    /// Whether there is room for more.
    fn add(&mut self, method: &'a ResolverSymbol, java_path: Option<&'a str>) -> bool {
        self.methods.push(method);
        match java_path.map(|path| path.rsplit_once('/').map_or(path, |(_, name)| name)) {
            Some(name) if !self.files.contains(&name) => self.files.push(name),
            Some(_) => {}
            None => self.others += 1,
        }
        !self.is_full()
    }

    fn is_full(&self) -> bool {
        self.files.len().max(self.others) > self.most
    }
}

/// The classes below a type by their names, up to four levels down and the nearest first.
pub(super) struct ClassesBelow<'a> {
    names: Vec<&'a str>,
    places: HashMap<&'a str, u32>,
}

impl<'a> ClassesBelow<'a> {
    fn new(root: &'a str, subclasses_by_base: &HashMap<&'a str, Vec<&'a str>>) -> Self {
        let mut names = vec![root];
        let mut places: HashMap<&str, u32> = HashMap::default();
        places.insert(root, 0);
        let mut at = 0;
        for _ in 0..4 {
            let end = names.len();
            while at < end {
                for &sub in subclasses_by_base.get(names[at]).into_iter().flatten() {
                    if !places.contains_key(sub) {
                        places.insert(sub, names.len() as u32);
                        names.push(sub);
                    }
                }
                at += 1;
            }
        }
        ClassesBelow { names, places }
    }

    fn names(&self) -> &[&'a str] {
        &self.names[1..]
    }

    fn len(&self) -> usize {
        self.names().len()
    }

    fn place(&self, class: &str) -> Option<u32> {
        self.places.get(class).copied().filter(|&place| place > 0)
    }
}

/// `ClassesBelow` for each type that a call asked for.
#[derive(Default)]
pub(in crate::resolver) struct SubclassesBelow<'a>(std::sync::RwLock<HashMap<&'a str, std::sync::Arc<ClassesBelow<'a>>>>);

impl<'a> SubclassesBelow<'a> {
    fn of(&self, root: &str, subclasses_by_base: &HashMap<&'a str, Vec<&'a str>>) -> Option<std::sync::Arc<ClassesBelow<'a>>> {
        let (&root, _) = subclasses_by_base.get_key_value(root)?;
        if let Some(known) = self.0.read().unwrap_or_else(|e| e.into_inner()).get(root) {
            return Some(known.clone());
        }
        let below = std::sync::Arc::new(ClassesBelow::new(root, subclasses_by_base));
        self.0.write().unwrap_or_else(|e| e.into_inner()).insert(root, below.clone());
        Some(below)
    }
}

/// Adds all the classes that `next` leads to from those in the list.
fn add_all(classes: &mut Vec<i64>, next: &HashMap<i64, Vec<i64>>) {
    let mut known: HashSet<i64> = classes.iter().copied().collect();
    let mut at = 0;
    while let Some(class) = classes.get(at) {
        at += 1;
        classes.extend(next.get(class).into_iter().flatten().filter(|class| known.insert(**class)));
    }
}

impl<'a> Call<'_, 'a> {
    /// The names of the classes that the object around the call can have, and of all their bases: each class below the one
    /// that holds the call. Empty when that one is not known. By name, since a class can have a copy in another source tree.
    fn classes_of_self(&self) -> HashSet<&'a str> {
        let &File { repo, file_id, .. } = self.file;
        let around = std::iter::successors(self.caller_qname.as_str().rsplit_once_cc(), |(owner, _)| owner.rsplit_once_cc());
        let around = around.filter_map(|(owner, _)| repo.sym_by_file_qname.get(&(*file_id, owner)).filter(|s| repo.is_class_like(s)));
        let mut classes: Vec<i64> = around.map(|s| s.id).collect();
        add_all(&mut classes, repo.resolved_subs_by_sym_id);
        add_all(&mut classes, repo.resolved_bases_by_sym_id);
        classes.iter().filter_map(|class| Some(repo.sym_by_id.get(class)?.qualified_name())).collect()
    }
}

impl<'a> Repo<'a> {
    /// Rust: the methods that types have for the method `of` of the trait `of_trait`. They have no `pub`.
    fn rust_implementations(&self, of: &'a ResolverSymbol, of_trait: &str) -> impl Iterator<Item = &'a ResolverSymbol> + use<'_, 'a> {
        let name = of.name();
        let owner = self.sym_by_file_qname.get(&(of.file_id, of_trait)).filter(|owner| owner.kind == SymbolKind::Trait);
        let types = owner.and_then(|owner| self.rust_impls.get(owner.name())).into_iter().flatten();
        types.flat_map(move |&(file, class)| {
            let is_own = move |m: &&ResolverSymbol| m.qualified_name().rsplit_once_cc().is_some_and(|(owner, _)| owner == class);
            let named = self.syms_by_file_name.get(&(file, name)).into_iter().flatten().copied();
            named.filter(is_own).filter(|m| !m.exported && !m.is_pub_vis())
        })
    }
}

impl<'a> Repo<'a> {
    /// TypeScript: the functions that objects have for the method `of` of the type `class`, or for one that a type below it
    /// inherits: `useValue` in `const by: OverrideBy = { useValue () {} }`. `file` has the call.
    fn in_ts_objects(&self, file: i64, class: Option<i64>, of: &'a ResolverSymbol) -> impl Iterator<Item = &'a ResolverSymbol> + use<'_, 'a> {
        let mut types: Vec<i64> = class.into_iter().collect();
        add_all(&mut types, self.resolved_subs_by_sym_id);
        let types = types.into_iter().filter_map(|id| self.sym_by_id.get(&id));
        let functions = types.flat_map(|ty| self.ts_members.get(&(ty.file_id, ty.qualified_name(), of.name()))).flatten();
        functions.filter_map(move |(id, is_local)| self.sym_by_id.get(id).copied().filter(|function| !is_local || function.file_id == file))
    }
}

/// The overrides in subclasses that a call of a base method can reach.
pub(super) fn add_overrides<'a>(cx: &Call<'_, 'a>, found: &mut Found<'a>) {
    let &Call { file, src_sym, src_sym_id, src_is_test, anon_super, .. } = cx;
    let &File { repo, src_file, .. } = file;
    if src_file.language == Language::Go {
        return add_go_targets(cx, found);
    }
    // No other object than this one.
    if found.in_object.is_some() {
        return;
    }
    let &Repo {
        file_by_id, syms_by_name, syms_by_type_method, methods_by_class_id, subclasses_by_base,
        resolved_subs_by_sym_id, java_overload_params,
        ..
    } = repo;
    // Swift: `self.isFile(path.url)` in the `isFile` of an extension is one of the protocol, which is no symbol.
    let is_on_self = cx.not_itself && (found.is_self_recv_call || cx.receiver.is_none());
    let of_protocol = src_sym.filter(|_| is_on_self && src_file.language == Language::Swift && found.resolved.is_empty());
    let of_protocol = of_protocol.map(|own| (own, 0.0, "self_method"));
    // Polymorphic dispatch: when a call resolves to a base-class method (e.g.
    // `transport.handle_request(...)` -> `BaseTransport::handle_request`), also link to
    // subclass overrides (`MockTransport::handle_request`, `WSGITransport::handle_request`, ...)
    // at weight 0.78 (< 0.80 cycle gate so cycles stays cycle-free while impact/dead see overrides).
    if !found.resolved.is_empty() || of_protocol.is_some() {
        // Java: a subclass method with other parameter types is another overload.
        let other_overload = |base: &ResolverSymbol, sub: &ResolverSymbol| {
            let params = |m: &ResolverSymbol| java_overload_params.get(&m.id);
            src_file.language == Language::Java
                && matches!((params(base), params(sub)), (Some(b), Some(s)) if !b.may_override(s))
        };
        let mut poly_overrides: Vec<&ResolverSymbol> = Vec::new();
        let mut existing_ids: HashSet<i64> = found.resolved.iter().map(|(s, _, _)| s.id).collect();
        // `fun Sink.done() { close() }` calls what the class of the sink has, as `sink.close()` does.
        let in_extension = src_sym.is_some_and(|s| s.is_kt_ext());
        for (dst, _w, reason) in found.resolved.iter().chain(&of_protocol) {
            // C++: the name led to the method, whatever type the receiver seemed to have.
            let by_name = src_file.language.is_c() && matches!(*reason, "imported_file_method" | "same_file_method" | "unique_global");
            // A Java static method (`ImmutableMultiset.copyOf`) is hidden by a subclass's
            // same-signature one, never overridden.
            // Nor does a Kotlin extension function have overrides.
            if dst.kind != SymbolKind::Method
                || dst.is_kt_ext()
                || anon_super.is_some()
                || (dst.is_static() && src_file.language == Language::Java)
                || !by_name && !(in_extension && matches!(*reason, "split_impl_self_method" | "same_file"))
                    // Swift: an extension and its type can be in two files.
                    && !(src_file.language == Language::Swift && *reason == "split_impl_self_method") && !matches!(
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
            let is_rust = src_file.language == Language::Rust;
            let mut below = Overrides { most: 10, ..Default::default() };
            // `run()` of the base of a class is a call on its own object: never one of a class beside it.
            let is_on_self = *reason == "inherited_self_method" && found.dispatch_class_id.is_none();
            let of_self = std::cell::OnceCell::new();
            let is_beside = |ov: &ResolverSymbol| {
                let of_self = of_self.get_or_init(|| cx.classes_of_self());
                !of_self.is_empty() && ov.qualified_name().rsplit_once_cc().is_some_and(|(owner, _)| !of_self.contains(owner))
            };
            let mut add = |ov: &'a ResolverSymbol| {
                if existing_ids.contains(&ov.id) || Some(ov.id) == src_sym_id || ov.is_kt_ext() || other_overload(dst, ov) || is_on_self && is_beside(ov) {
                    return true;
                }
                // `interface Shop extends Store { open: () => void }` has no code for it.
                let Some(df) = file_by_id.get(&ov.file_id).filter(|_| !ov.is_abstract) else {
                    return true;
                };
                if !languages_compatible(src_file.language, df.language) || (!src_is_test && (ov.is_test || df.is_test)) {
                    return true;
                }
                below.add(ov, (src_file.language == Language::Java).then_some(df.path.as_str()))
            };
            // C++: the name of a class in a namespace is not the one a subclass gives.
            let by_owner = by_name || src_file.language.is_c() && found.dispatch_type.is_none();
            let root = found.dispatch_class_id.filter(|_| !by_name).or_else(|| by_owner.then(|| repo.cpp_owner(dst)).flatten());
            if src_file.language.is_js() && !repo.ts_members.is_empty() {
                let owner = || repo.sym_by_file_qname.get(&(dst.file_id, base_owner)).map(|owner| owner.id);
                repo.in_ts_objects(*file.file_id, found.dispatch_class_id.or_else(owner), dst).all(&mut add);
            }
            if is_rust {
                // A type that has the trait runs its own method, and here it has none.
                let is_trait = |id: i64| repo.sym_by_id.get(&id).is_none_or(|class| class.kind == SymbolKind::Trait);
                if found.dispatch_class_id.is_none_or(is_trait) {
                    repo.rust_implementations(dst, base_owner).all(add);
                }
            } else if let Some(root_cls_id) = root {
                let mut classes: Vec<(i64, usize)> = Vec::new();
                let mut visited_ids: HashSet<i64> = HashSet::new();
                if resolved_subs_by_sym_id.contains_key(&root_cls_id) {
                    classes.push((root_cls_id, 0));
                    visited_ids.insert(root_cls_id);
                }
                let mut at = 0;
                'walk: while let Some(&(cur_id, depth)) = classes.get(at) {
                    at += 1;
                    if depth >= 4 {
                        continue;
                    }
                    for &sub_id in resolved_subs_by_sym_id.get(&cur_id).into_iter().flatten() {
                        if !visited_ids.insert(sub_id) {
                            continue;
                        }
                        let own = methods_by_class_id.get(&(sub_id, dst.name())).into_iter().flatten();
                        if !own.copied().all(&mut add) {
                            break 'walk;
                        }
                        classes.push((sub_id, depth + 1));
                    }
                }
            } else if let Some(classes) = repo.subclasses_below.of(found.dispatch_type.as_deref().unwrap_or(base_owner), subclasses_by_base) {
                // A test class has thousands of subclasses, and few of them have a method of the name.
                // A Ruby `name=` is only known by its class.
                let named = syms_by_name.get(dst.name()).unwrap_or_default();
                if named.len() < classes.len() && !dst.name().ends_with('=') {
                    let mut own: Vec<(u32, &ResolverSymbol)> = named
                        .iter()
                        .filter_map(|m| {
                            let (owner, _) = crate::symindex::type_method_key(m.qualified_name())?;
                            Some((classes.place(owner)?, *m))
                        })
                        .collect();
                    own.sort_by_key(|(place, _)| *place);
                    own.into_iter().all(|(_, m)| add(m));
                } else {
                    let own = |class: &&'a str| syms_by_type_method.get(&(*class, dst.name())).unwrap_or_default();
                    classes.names().iter().flat_map(own).copied().all(add);
                }
            }
            if below.is_full() {
                found.overrides_left_out = true;
                continue;
            }
            let mut found_for_base = below.methods;
            if src_file.language == Language::Java {
                let paths: Vec<&str> = found_for_base.iter().map(|m| repo.path_of(m)).collect();
                prefer_caller_tree(&mut found_for_base, &src_file.path, &paths);
            }
            if found_for_base.len() > 10 {
                found.overrides_left_out = true;
                continue;
            }
            for ov in found_for_base {
                if existing_ids.insert(ov.id) {
                    poly_overrides.push(ov);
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
        src_sym_id,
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
            repo.kotlin.reaches(src_file.id, d) || file_by_id.get(&d.file_id).is_none_or(|f| f.language != Language::Kotlin)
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
            let expect = syms_by_name.get(d.name()).into_iter().flatten().copied().filter(|e| {
                e.is_kt_expect()
                    && e.same_params(d)
                    && e.qualified_name() == d.qualified_name()
                    && kotlin_package.get(&e.file_id) == kotlin_package.get(&d.file_id)
            });
            for e in expect {
                if seen.insert(e.id) {
                    extra.push((e, w, why));
                }
            }
        }
        found.resolved.extend(extra);
    }
    cx.kotlin_closest(&mut found.resolved, |(dst, ..)| dst);
    // The overrides and `actual` declarations added above can be private too.
    found.resolved.retain(|(dst, _, _)| !cx.closed_here(dst));

    if picks_by_arg_count(src_file.language) {
        if let Some(argc) = arg_count {
            found.resolved.retain(|(dst, _, reason)| {
                if reason.starts_with("csharp_ext_") {
                    cx.extension_takes(dst)
                } else {
                    dst.matches_arity(argc) && cx.takes_types(dst)
                }
            });
            // More than three C# extension overloads fit the argument count (Polly's
            // `WaitAndRetryAsync`: 17 fit two arguments) and differ in parameter types the
            // resolver does not know: any pick is a guess, and impact lists the site as
            // unresolved instead.
            let is_ext = |r: &str| r.starts_with("csharp_ext_");
            if src_file.language == Language::CSharp && found.resolved.iter().filter(|(_, _, r)| is_ext(r)).count() > 3 {
                found.resolved.retain(|(_, _, r)| !is_ext(r));
                found.overrides_left_out = true;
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
