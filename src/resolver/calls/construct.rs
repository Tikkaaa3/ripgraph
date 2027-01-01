//! Calls that make an object: `new T()`, `super(..)`, Swift `.member(..)`.

use super::*;

/// JS: what stands before the dot in `new a.B()`.
enum JsOwner {
    None,
    /// All of a file: `import * as THREE from './three.js'`.
    Module(i64),
    /// A class, function or object of a file.
    Member(i64, String),
    Unknown,
}

/// Dedicated path for `@new` constructor calls (`new Type(...)`, C++/Java/C#/PHP/JS):
/// resolve to constructor (`Type::Type` / `Type::__construct` / `Type::initialize` / `Type::constructor`)
/// filtered by arity where available, AND link to the Class/Struct (or JS constructor Function).
pub(super) fn link_new(
    cx: &Call,
    barrel_cache: &mut BarrelCache,
    edges: &mut Vec<ResolvedEdge>,
    results: &mut CallResults,
) {
    let &Call {
        file, ref callee_name, ref line, arg_count, call_labels, src_sym, src_sym_id, owner_caller,
        rb_new_ns,
        ..
    } = cx;
    let &File { repo, src_file, file_id, file_imp_binds, .. } = file;
    let &Repo {
        file_by_id, sym_by_id, syms_by_name, syms_by_file_name,
        library_types, barrel_star, barrel_named, swift_targets, swift_sigs,
        methods_by_class_id, ts_external_bindings,
        ..
    } = repo;
    let known_class_names = file.known_class_names;
    // C++: `X() : rng(seed)` makes a field or a base of `X`.
    let made = cx.cpp_init.map(|given| cx.cpp_init_class(given));
    let (callee_name, is_unsure) = match &made {
        Some(CppInit::Value) => {
            results.set(CallResult::LocalValue);
            return;
        }
        Some(CppInit::Object { class, is_sure }) => (&StrRef(class), !is_sure),
        Some(CppInit::Base) | None => (callee_name, false),
    };
    let aliased = file.cpp_class_of_alias(callee_name);
    let callee_name = &aliased.as_deref().map_or(StrRef(callee_name.as_str()), StrRef);
    // Kotlin: `Deflater(nowrap = true)` inside a class that declares `fun Deflater(..)`
    // calls that member, which shadows the class's constructor.
    if src_file.language == Language::Kotlin && !owner_caller.is_empty() {
        let member: Vec<&ResolverSymbol> = syms_by_file_name
            .get(&(*file_id, callee_name.as_str()))
            .into_iter()
            .flatten()
            .copied()
            .filter(|s| {
                s.kind == SymbolKind::Method
                    && Some(s.id) != src_sym_id
                    // A secondary constructor (`Segment::Segment`) is not such a member.
                    && s.qualified_name().rsplit_once_cc().is_some_and(|(o, _)| {
                        o.rsplit_cc().next() != Some(callee_name.as_str())
                            && (owner_caller == o
                                || owner_caller.strip_prefix(o).is_some_and(|r| r.starts_with("::")))
                    })
                    && arg_count.map_or(true, |k| s.matches_arity(k))
            })
            .collect();
        if member.len() == 1 {
            edges.push(ResolvedEdge {
                src_file_id: *file_id,
                dst_file_id: member[0].file_id,
                src_symbol_id: src_sym_id,
                dst_symbol_id: Some(member[0].id),
                kind: EdgeKind::Calls,
                weight: 0.9,
                line: Some(*line),
                detail: Cow::Borrowed("self_method"),
            });
            return;
        }
    }
    // `LOW, HIGH(2)` in an enum: each constant is one of the enum around it.
    if let Some(own) = src_sym.filter(|s| src_file.language.is_jvm() && s.kind == SymbolKind::Enum && s.name() == callee_name.as_str()) {
        let mut made = vec![(own, 0.94, "new_same_file")];
        if src_file.language == Language::Kotlin {
            made.extend(cx.kotlin_constructor_links(own, "new_same_file"));
        } else {
            let constructors = methods_by_class_id.get(&(own.id, own.name())).into_iter().flatten();
            made.extend(constructors.filter(|s| arg_count.is_none_or(|k| s.matches_arity(k))).map(|s| (*s, 0.94, "new_same_file")));
        }
        edges.extend(made.into_iter().map(|(dst, weight, reason)| ResolvedEdge {
            src_file_id: *file_id,
            dst_file_id: dst.file_id,
            src_symbol_id: src_sym_id,
            dst_symbol_id: Some(dst.id),
            kind: EdgeKind::Calls,
            weight,
            line: Some(*line),
            detail: Cow::Borrowed(reason),
        }));
        return;
    }
    let mut rb_new_ns = rb_new_ns;
    if let Some(outer) = rb_new_ns.filter(|_| src_file.language == Language::Java) {
        let nested = format!("{outer}::{callee_name}");
        let declared = syms_by_name.get(callee_name.as_str()).into_iter().flatten().any(|s| {
            s.qualified_name().strip_suffix(nested.as_str()).is_some_and(|q| q.is_empty() || q.ends_with("::"))
        });
        if !declared && !known_class_names.contains(outer) {
            results.set(CallResult::Outside);
            return;
        }
        // `Outer` gets the class from its own base.
        if !declared {
            rb_new_ns = None;
        }
    }
    // JS: a class of a module (`new THREE.Mesh()`), or a member of a class or function (`new Stats.Panel()`).
    let mut js_owner = JsOwner::None;
    if let Some(on) = rb_new_ns.take_if(|_| src_file.language.is_js()) {
        let first = on.split('.').next().unwrap_or(on);
        let binding = file_imp_binds.and_then(|b| b.get(first));
        let is_outside = ts_external_bindings.get(file_id).is_some_and(|names| names.contains(first));
        let is_builtin = matches!(first, "Intl" | "WebAssembly") && !syms_by_name.contains_key(first);
        if (is_outside || is_builtin) && binding.is_none() && cx.lookup_local_bind(first).is_none() {
            // A file of the repo that is not indexed (`../build/three.module.js`) can be the class of that
            // name in another file.
            if file.outside(&[first]) == CallResult::Outside {
                results.set(CallResult::Outside);
                return;
            }
        }
        js_owner = match binding {
            _ if first != on => JsOwner::Unknown,
            Some((fid, None)) => JsOwner::Module(fid),
            Some((fid, Some(name))) if name == "*" => JsOwner::Module(fid),
            Some((fid, Some(name))) => JsOwner::Member(fid, name.to_string()),
            None if syms_by_file_name.get(&(*file_id, on)).is_some_and(|l| l.iter().any(|s| s.kind != SymbolKind::Method)) => {
                JsOwner::Member(*file_id, on.to_string())
            }
            None => JsOwner::Unknown,
        };
    }
    // A Swift nested type (`Outer.Version`) is named bare only inside `Outer` or an
    // extension of it; elsewhere a bare `Version(...)` is another type.
    let swift_nested_visible = |s: &ResolverSymbol| {
        src_file.language != Language::Swift
            || s.qualified_name().rsplit_once_cc().is_none_or(|(outer, _)| {
                owner_caller == outer
                    || owner_caller
                        .strip_prefix(outer)
                        .is_some_and(|rest| rest.starts_with("::"))
            })
    };
    let in_rb_ns = |s: &&ResolverSymbol| {
        rb_new_ns.is_none_or(|ns| {
            let qn = s.qualified_name();
            // C# names carry no namespace: the outer segment of an alias target may be
            // one, so a top-level type fits too.
            if src_file.language == Language::CSharp && qn == callee_name.as_str() {
                return true;
            }
            qn.strip_suffix(callee_name.as_str())
                .and_then(|head| head.strip_suffix("::"))
                .is_some_and(|head| {
                    head == ns || head.ends_with(&format!("::{ns}"))
                })
        })
    };
    let is_ctor_target = |s: &&ResolverSymbol| {
        in_rb_ns(s)
            && (matches!(s.kind, SymbolKind::Class | SymbolKind::Struct)
            || (matches!(src_file.language, Language::Swift | Language::Cpp) && s.kind == SymbolKind::Enum)
            || (matches!(
                src_file.language,
                Language::JavaScript
                    | Language::TypeScript
                    | Language::Tsx
                    | Language::Kotlin
                    | Language::Swift
            ) && s.kind == SymbolKind::Function))
            && swift_nested_visible(s)
            && !cx.closed_here(s)
            && cx.names_class(s)
    };
    let ctor_method_name: Option<&str> = match src_file.language {
        Language::Php => Some("__construct"),
        Language::Ruby => Some("initialize"),
        Language::Swift => Some("init"),
        Language::Cpp | Language::C | Language::Java | Language::CSharp | Language::Kotlin => {
            Some(callee_name.as_str())
        }
        _ => None,
    };
    let mut class_hits: Vec<(&ResolverSymbol, f64, &'static str)> = Vec::new();
    let mut ctor_hits: Vec<(&ResolverSymbol, f64, &'static str)> = Vec::new();
    let mut left_out = false;

    if src_file.language == Language::Kotlin {
        let mut hits = cx.kotlin_in_scope();
        // `constructor(a: Int) : this(a, 1)` means another constructor of the class.
        let owner = src_sym.and_then(|s| s.qualified_name().rsplit_once_cc()).map(|(owner, _)| owner);
        if src_sym.is_some_and(|s| s.kind == SymbolKind::Method && s.name() == callee_name.as_str()) {
            let own = |s: &ResolverSymbol| s.kind == SymbolKind::Class && Some(s.qualified_name()) == owner;
            if hits.iter().any(|s| own(s)) {
                hits.retain(|s| own(s));
            }
        }
        if !cx.few_fit(&hits) {
            results.set(CallResult::Capped);
            return;
        }
        let rule = if at_most(1, &hits) { "new_imported" } else { "overload_ambiguous" };
        class_hits.extend(hits.into_iter().map(|s| (s, 0.92, rule)));
    }
    match &js_owner {
        JsOwner::Module(fid) => {
            let made = resolve_through_barrels(*fid, callee_name, syms_by_file_name, barrel_star, barrel_named, barrel_cache);
            let made = made.and_then(|(_, id)| sym_by_id.get(&id)).filter(|s| is_ctor_target(s));
            class_hits.extend(made.map(|s| (*s, 0.92, "new_imported")));
        }
        JsOwner::Member(fid, owner) => {
            let name = format!("{owner}::{callee_name}");
            let named = syms_by_file_name.get(&(*fid, callee_name.as_str())).into_iter().flatten();
            class_hits.extend(named.filter(|s| s.qualified_name() == name).map(|s| (*s, 0.92, "new_imported")));
        }
        _ => {}
    }
    if src_file.language == Language::Ruby {
        let written = rb_new_ns.map_or_else(|| callee_name.to_string(), |outer| format!("{outer}::{callee_name}"));
        let mut seen = ruby_constant(cx.caller_qname.as_str(), &written, None, syms_by_name, file_by_id);
        // `Hash.new` is that of Ruby, not some `ParamsBuilder::Hash`, unless a class above the caller has one.
        if seen.is_empty() && rb_new_ns.is_none() && is_ruby_class(callee_name) && !cx.ruby_inherits_constant() {
            results.set(CallResult::Outside);
            return;
        }
        // `Rack::Protection.new(app)` of a module that has its own `def self.new`.
        if let Some(own) = seen.iter().filter(|s| s.kind == SymbolKind::Module).find_map(|module| repo.ruby_new_of(module)) {
            let rule = if own.file_id == *file_id { "new_same_file" } else { "new_imported" };
            if Some(own.id) != src_sym_id {
                edges.push(cx.calls_edge(own, 0.92, rule));
            }
            results.set(CallResult::NotVisible);
            return;
        }
        // The part of a class that makes the object, if it is opened again.
        if seen.len() > 1 {
            seen.retain(|s| methods_by_class_id.contains_key(&(s.id, "initialize")));
        }
        if let [class] = seen.as_slice() {
            class_hits.push((*class, 0.92, if class.file_id == *file_id { "new_same_file" } else { "new_imported" }));
            class_hits.retain(|(s, ..)| is_ctor_target(s));
        }
    }
    let is_guess = class_hits.is_empty() && !matches!(js_owner, JsOwner::None) || is_unsure;
    // `function Store () {}` in the JS function around the call.
    if src_file.language.is_js() && class_hits.is_empty() {
        let local = cx.lookup_local_bind(callee_name).and_then(|tag| repo.sym_by_file_qname.get(&(*file_id, tag.strip_prefix("@fn:")?)));
        class_hits.extend(local.map(|s| (*s, 0.94, "new_same_file")));
    }
    // 1. Same-file class/constructor
    if let Some(list) = syms_by_file_name.get(&(*file_id, callee_name.as_str())).filter(|_| class_hits.is_empty()) {
        for s in list {
            if is_ctor_target(s) {
                class_hits.push((*s, 0.94, "new_same_file"));
            }
        }
    }
    // Tests and closures reuse a class name in sibling scopes (`test('a', () => {
    // class Mock {}; new Mock() })`). The one declared earlier inside the calling
    // scope wins.
    if src_file.language.is_js() && class_hits.len() > 1
    {
        if let Some(caller) = src_sym {
            // Whole lines only: minified bundles put every scope on one line.
            let inside = |s: &ResolverSymbol| {
                caller.start_line < s.start_line && (s.end_line as usize) < *line
            };
            if class_hits.iter().filter(|(s, _, _)| inside(s)).count() == 1 {
                class_hits.retain(|(s, _, _)| inside(s));
            }
        }
    }
    // Bundlers reuse short constructor names in independent closures. A file
    // match alone cannot distinguish them. Prefer an explicit local binding.
    if src_file.language == Language::JavaScript && class_hits.len() > 1 {
        if let Some(target) = cx.lookup_local_bind(callee_name)
            .and_then(|binding| binding.strip_prefix("@fn:"))
        {
            class_hits.retain(|(s, _, _)| s.qualified_name() == target);
        }
        if class_hits.len() != 1 {
            results.set(CallResult::NotVisible);
            return;
        }
    }
    // 1b. Explicit imported binding (`const Em = require('./emitter'); new Em()` or aliased import)
    if class_hits.is_empty() {
        if let Some((dst_fid, orig_opt)) =
            file_imp_binds.and_then(|m| m.get(callee_name.as_str()))
        {
            let lookup = orig_opt.as_deref().unwrap_or(callee_name.as_str());
            if let Some((_rfid, rsid)) = resolve_through_barrels(
                dst_fid,
                lookup,
                &syms_by_file_name,
                &barrel_star,
                &barrel_named,
                barrel_cache,
            ) {
                if let Some(s) = sym_by_id.get(&rsid) {
                    if is_ctor_target(s) {
                        class_hits.push((*s, 0.92, "new_imported"));
                    }
                }
            }
            if class_hits.is_empty() {
                if let Some(list) = syms_by_file_name.get(&(dst_fid, lookup)) {
                    for s in list {
                        if is_ctor_target(s) {
                            class_hits.push((*s, 0.92, "new_imported"));
                        }
                    }
                }
            }
        }
    }
    // `import java.io.IOException;`: the call constructs that class, not a repo one.
    let library_class = library_types.library_names.contains(&(*file_id, callee_name.as_str()));
    // 1c. PHP: a class of the file's own namespace needs no `use`.
    if class_hits.is_empty() && src_file.language == Language::Php && !library_class {
        if let Some(fid) = cx.file.php_same_namespace_file(callee_name.as_str()) {
            if let Some(list) = syms_by_file_name.get(&(fid, callee_name.as_str())) {
                for s in list {
                    if is_ctor_target(s) {
                        class_hits.push((*s, 0.92, "new_imported"));
                    }
                }
            }
        }
    }
    // 2. Imported files (and Java same-package siblings). Not PHP: a `use` names one
    // class (bound in 1b), and another imported file's same-named class is either
    // imported under an alias or not imported at all.
    if class_hits.is_empty() && src_file.language != Language::Php && !library_class {
        if let Some(imps) = cx.file.imports_by_path() {
            for dst_fid in imps {
                if let Some(list) = syms_by_file_name.get(&(*dst_fid, callee_name.as_str()))
                {
                    for s in list {
                        // TS constructs classes only: an unbound `new Response(..)` is
                        // the Web API class, not an imported module's function.
                        if is_ctor_target(s)
                            && (s.kind == SymbolKind::Class
                                || !matches!(
                                    src_file.language,
                                    Language::TypeScript | Language::Tsx
                                ))
                        {
                            class_hits.push((*s, 0.90, "new_imported"));
                        }
                    }
                }
            }
        }
    }
    // Kotlin multiplatform: a class in a source set of another platform family is not
    // visible (a `nix` file never sees a `jvm` class of its package).
    if src_file.language == Language::Kotlin && !class_hits.is_empty() {
        class_hits.retain(|(s, _, _)| repo.kotlin.reaches(src_file.id, s));
    }
    if class_hits.is_empty() && src_file.language == Language::Java && !library_class {
        let sd = parent_dir(&src_file.path);
        if let Some(all_hits) = syms_by_name.get(callee_name.as_str()) {
            for s in all_hits {
                if is_ctor_target(s)
                    && file_by_id.get(&s.file_id).is_some_and(|f| {
                        f.language == Language::Java && parent_dir(&f.path) == sd
                    })
                {
                    class_hits.push((*s, 0.90, "new_same_package"));
                }
            }
            // The same package in another source folder (`src/test/java` and `src/main/java`).
            if class_hits.is_empty() {
                let package = java_package_dir(&src_file.path);
                let path_of = |s: &ResolverSymbol| file_by_id.get(&s.file_id).map_or("", |f| f.path.as_str());
                let mut found: Vec<&ResolverSymbol> = all_hits
                    .iter()
                    .copied()
                    .filter(|s| {
                        is_ctor_target(s)
                            && (rb_new_ns.is_some() || s.qualified_name() == s.name())
                            && path_of(s).ends_with(".java")
                            && java_package_dir(path_of(s)) == package
                    })
                    .collect();
                let paths: Vec<&str> = found.iter().map(|s| path_of(s)).collect();
                prefer_caller_tree(&mut found, &src_file.path, &paths);
                if let [only] = found.as_slice() {
                    class_hits.push((*only, 0.90, "new_same_package"));
                }
            }
        }
    }
    // 3. Unique repo-wide compatible type
    if class_hits.is_empty() && !library_class {
        if let Some(all_hits) = syms_by_name.get(callee_name.as_str()) {
            let compat: Vec<&ResolverSymbol> = all_hits
                .iter()
                .copied()
                .filter(|s| {
                    is_ctor_target(s)
                        && !repo.hidden_from_global(src_file, s)
                        // TS constructs classes only: an unbound `new Response(..)` is
                        // the Web API class, not a repo's `const Response = (..) => ..`.
                        && (s.kind == SymbolKind::Class
                            || !matches!(
                                src_file.language,
                                Language::TypeScript | Language::Tsx
                            ))
                        // A class declared in another test file (in its `describe(..)`
                        // callback, or exported to tests that import it) is not a
                        // global of this module.
                        && !(s.file_id != src_file.id
                            && src_file.language.is_js()
                            && (file_by_id.get(&s.file_id).is_some_and(|f| f.is_test)
                                || s.qualified_name().split("::").any(|seg| {
                                    seg.starts_with("describe:")
                                        || seg.starts_with("it(")
                                        || seg.starts_with("test(")
                                })))
                        && file_by_id.get(&s.file_id).is_some_and(|df| {
                            languages_compatible(src_file.language, df.language)
                                && (src_file.language != Language::Kotlin
                                    || repo.kotlin.reaches(src_file.id, s))
                        })
                })
                .collect();
            let prod: Vec<&ResolverSymbol> = compat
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
            let mut eff = if !prod.is_empty() { prod } else { compat };
            let partial = repo.methods_by_class_id.partial();
            eff.retain(|s| partial.main_part(s.id) == s.id);
            if src_file.language == Language::CSharp {
                keep_nearest_namespace_csharp(&mut eff, *file_id, repo.declared);
            }
            if eff.len() == 1 {
                class_hits.push((eff[0], 0.82, "new_global"));
            }
        }
    }

    if let Some(CppInit::Object { .. }) = &made {
        // One value for a class without a constructor for it is an object of the class, or gives one.
        let is_copy = |class: &ResolverSymbol| {
            let own = methods_by_class_id.get(&(class.id, class.name())).into_iter().flatten();
            cx.cpp_init != Some(crate::parser::CPP_INIT_PLAIN) && !own.into_iter().any(|s| s.matches_arity(1))
        };
        let found = class_hits.len();
        class_hits.retain(|(s, ..)| s.kind != SymbolKind::Enum && !is_copy(s));
        if class_hits.is_empty() && found > 0 {
            results.set(CallResult::LocalValue);
            return;
        }
    }
    if is_guess {
        for hit in &mut class_hits {
            (hit.1, hit.2) = (0.5, "unique_global");
        }
    }
    // Inside `Config`, a bare `Version` is `Config.Version`: the innermost enclosing
    // type's nested type shadows outer and top-level ones.
    if src_file.language == Language::Swift && class_hits.len() > 1 {
        let depth = |d: &ResolverSymbol| {
            d.qualified_name()
                .rsplit_once_cc()
                .filter(|(outer, _)| {
                    owner_caller == *outer
                        || owner_caller
                            .strip_prefix(outer)
                            .is_some_and(|rest| rest.starts_with("::"))
                })
                .map_or(0, |(outer, _)| outer.len())
        };
        let best = class_hits.iter().map(|(d, _, _)| depth(d)).max().unwrap_or(0);
        if best > 0 {
            class_hits.retain(|(d, _, _)| depth(d) == best);
        }
    }
    // A capitalized Swift function (`XCTAssertEqual(a, b)`) is a call like any other: its
    // overloads must fit the arguments.
    if let (Language::Swift, Some(call)) = (src_file.language, call_labels) {
        if class_hits.iter().any(|(s, _, _)| swift_sigs.contains_key(&s.id)) {
            let may_fit = class_hits.iter().any(|(s, _, _)| swift_sigs.get(&s.id).is_some_and(|sig| crate::swift_args::may_fit(sig, call)));
            swift_pick_overloads(&mut class_hits, call, &swift_sigs, &swift_targets);
            // `XCTAssertEqual(a, b)` with an own overload for tuples: most likely the library's.
            if class_hits.is_empty() && may_fit {
                results.set(CallResult::OutsideGuess);
                return;
            }
        }
    }
    // Look up explicit constructor method on each resolved class (or up its superclass chain)
    if let Some(cm) = ctor_method_name {
        for &(cls, w, reason) in &class_hits {
            if src_file.language == Language::Swift {
                // Keep the type edge and choose the init whose parameter labels fit
                // the call. Without labels, only when the type and its extensions
                // agree on one init.
                ctor_hits.extend(cx.swift_inits(cls, w, reason));
                continue;
            }
            if !matches!(cls.kind, SymbolKind::Class | SymbolKind::Struct) {
                continue;
            }
            if src_file.language == Language::Kotlin {
                ctor_hits.extend(cx.kotlin_constructor_links(cls, reason));
                continue;
            }
            if let Some(own) = repo.ruby_new_of(cls).filter(|_| src_file.language == Language::Ruby) {
                ctor_hits.push((own, w, reason));
                ctor_hits.extend(repo.ruby_made_from_above(cls, own).map(|made| (made, w, reason)));
                continue;
            }
            let mut found_for_cls = false;
            // C#: another class of the file can have the name (`Box` and `Box<T>`), and a constructor
            // can be in another part of the class.
            if src_file.language == Language::CSharp {
                let made = methods_by_class_id.get(&(cls.id, cm)).into_iter().flatten();
                ctor_hits.extend(made.filter(|s| cx.takes(s)).map(|s| (*s, w, reason)));
                continue;
            }
            // A C++ constructor may be defined in another file than its class.
            if src_file.language == Language::Cpp {
                let mut made: Vec<&ResolverSymbol> =
                    methods_by_class_id.get(&(cls.id, cm)).cloned().unwrap_or_default();
                made.retain(|s| Some(s.id) != src_sym_id);
                cx.cpp_overloads(&mut made);
                if made.len() <= cpp::MOST_CONSTRUCTORS {
                    ctor_hits.extend(made.into_iter().map(|s| (s, w, reason)));
                } else {
                    left_out = true;
                }
                continue;
            }
            if let Some(list) = syms_by_file_name.get(&(cls.file_id, cm)) {
                for s in list {
                    if s.kind == SymbolKind::Method
                        && s.qualified_name()
                            .rsplit_once_cc()
                            .is_some_and(|(o, _)| {
                                o == cls.qualified_name()
                                    || o.rsplit_cc().next() == Some(cls.name())
                            })
                        && arg_count.map_or(true, |k| s.matches_arity(k))
                    {
                        ctor_hits.push((*s, w, reason));
                        found_for_cls = true;
                    }
                }
            }
            if !found_for_cls {
                for anc_ctor in repo.resolve_method_in_base_ids(cls.id, cm, |_| true) {
                    if arg_count.map_or(true, |k| anc_ctor.matches_arity(k)) {
                        ctor_hits.push((anc_ctor, w - 0.04, "new_inherited_ctor"));
                    }
                }
            }
        }
    }

    for (dst, weight, reason) in ctor_hits {
        if Some(dst.id) == src_sym_id || cx.closed_here(dst) {
            continue;
        }
        edges.push(ResolvedEdge {
            src_file_id: *file_id,
            dst_file_id: dst.file_id,
            src_symbol_id: src_sym_id,
            dst_symbol_id: Some(dst.id),
            kind: EdgeKind::Calls,
            weight,
            line: Some(*line),
            detail: Cow::Borrowed(reason),
        });
    }
    // A Swift type body building its own type (`static var x: Self { self.init() }`)
    // is a construction site like any other, not recursion.
    let src_is_type_body = src_file.language == Language::Swift
        && src_sym.is_some_and(|s| {
            matches!(s.kind, SymbolKind::Class | SymbolKind::Struct | SymbolKind::Enum)
        });
    for (dst, weight, reason) in class_hits {
        if Some(dst.id) == src_sym_id && !src_is_type_body {
            continue;
        }
        edges.push(ResolvedEdge {
            src_file_id: *file_id,
            dst_file_id: dst.file_id,
            src_symbol_id: src_sym_id,
            dst_symbol_id: Some(dst.id),
            kind: EdgeKind::Calls,
            weight,
            line: Some(*line),
            detail: Cow::Borrowed(reason),
        });
    }
    if left_out {
        results.set(CallResult::Capped);
        return;
    }
    let declared = known_class_names.contains(callee_name.as_str());
    let imported = ts_external_bindings.get(file_id).is_some_and(|names| names.contains(callee_name.as_str()));
    results.set(if imported {
        file.outside(&[callee_name.as_str()])
    } else if declared {
        CallResult::NotVisible
    } else {
        CallResult::Outside
    });
}

impl<'c, 'a> Call<'c, 'a> {
    /// The initializers of a Swift type, in it or in its extensions, that take the arguments.
    pub(super) fn swift_inits(
        &self,
        class: &ResolverSymbol,
        weight: f64,
        reason: &'static str,
    ) -> Vec<(&'a ResolverSymbol, f64, &'static str)> {
        let repo = self.file.repo;
        let &Repo { syms_by_name, syms_by_type_method, swift_targets, swift_sigs, .. } = repo;
        if !matches!(class.kind, SymbolKind::Class | SymbolKind::Struct | SymbolKind::Enum) {
            return Vec::new();
        }
        let module = |s: &ResolverSymbol| swift_targets.get(&s.file_id);
        // An extension in another module can be of the type of this name there.
        let has_own_type = |s: &ResolverSymbol| {
            let mut types = syms_by_name.get(class.name()).into_iter().flatten();
            types.any(|t| repo.is_class_like(t) && t.qualified_name() == class.qualified_name() && module(t) == module(s))
        };
        let inits = syms_by_type_method.get(&(class.name(), "init")).into_iter().flatten().copied();
        let mut fit: Vec<(&ResolverSymbol, f64, &'static str)> = inits
            .filter(|s| {
                s.kind == SymbolKind::Method
                    && swift_targets.contains_key(&s.file_id)
                    && (module(s) == module(class) || self.file.extension_visible(s) && !has_own_type(s))
                    && s.qualified_name().rsplit_once_cc().is_some_and(|(owner, _)| owner == class.qualified_name())
            })
            .map(|s| (s, weight, reason))
            .collect();
        match self.call_labels {
            Some(call) => swift_pick_overloads(&mut fit, call, swift_sigs, swift_targets),
            None if fit.len() > 1 => fit.clear(),
            None => {}
        }
        fit
    }
}

impl<'c, 'a> Call<'c, 'a> {
    fn calls_edge(&self, dst: &ResolverSymbol, weight: f64, reason: &'static str) -> ResolvedEdge {
        ResolvedEdge {
            src_file_id: *self.file.file_id,
            dst_file_id: dst.file_id,
            src_symbol_id: self.src_sym_id,
            dst_symbol_id: Some(dst.id),
            kind: EdgeKind::Calls,
            weight,
            line: Some(self.line),
            detail: Cow::Borrowed(reason),
        }
    }
}

/// Ruby: `new(..)` or `self.new(..)` in a method of a class, or `self.class.new(..)`, makes an object of that class.
/// So does `super` in its own `def self.new`. Whether it is such a call.
pub(super) fn link_ruby_new_of_self(cx: &Call, found: &[(&ResolverSymbol, f64, &'static str)], edges: &mut Vec<ResolvedEdge>) -> bool {
    let &Call { file, ref line, src_sym_id, owner_caller, .. } = cx;
    let &File { repo, src_file, file_id, .. } = file;
    let is_super = cx.receiver.is_some_and(|on| on.as_str() == "@super_ctor");
    if src_file.language != Language::Ruby
        || cx.callee_name.as_str() != "new"
        || !is_super && !cx.receiver.is_none_or(|on| matches!(on.trim(), "self" | "class"))
    {
        return false;
    }
    let own = match owner_caller.rsplit_once_cc() {
        Some((owner, _)) => repo.class_at(*file_id, owner, *line),
        None => {
            let around = repo.ruby_classes_by_file.get(file_id).into_iter().flatten().filter(|c| c.spans(*line));
            around.max_by_key(|c| c.start_line).copied().filter(|_| owner_caller == "<module>")
        }
    };
    let Some(own) = own.filter(|c| matches!(c.kind, SymbolKind::Class | SymbolKind::Struct)) else { return false };
    if let Some(new) = if is_super { repo.ruby_new_above(own) } else { repo.ruby_new_of(own) } {
        let made = repo.ruby_made_from_above(own, new).filter(|_| !is_super);
        for dst in std::iter::once(new).filter(|new| !found.iter().any(|(s, ..)| s.id == new.id)).chain(made) {
            if Some(dst.id) != src_sym_id {
                edges.push(cx.calls_edge(dst, 0.92, if dst.file_id == *file_id { "new_same_file" } else { "new_imported" }));
            }
        }
        return true;
    }
    let made_by = |class: &ResolverSymbol| repo.methods_by_class_id.get(&(class.id, "initialize")).into_iter().flatten().copied().next();
    // A class can be opened again in another file.
    let parts = ruby_constant("", own.qualified_name(), None, repo.syms_by_name, repo.file_by_id);
    let class = std::iter::once(own).chain(parts).find(|class| made_by(class).is_some()).unwrap_or(own);
    let mut links = vec![(class, 0.92, if class.file_id == *file_id { "new_same_file" } else { "new_imported" })];
    match made_by(class) {
        Some(made) => links.push((made, 0.92, links[0].2)),
        None => links.extend(repo.resolve_method_in_base_ids(own.id, "initialize", |_| true).into_iter().map(|made| (made, 0.88, "new_inherited_ctor"))),
    }
    if is_super {
        links.remove(0);
    }
    edges.extend(links.into_iter().filter(|(dst, ..)| Some(dst.id) != src_sym_id).map(|(dst, weight, reason)| cx.calls_edge(dst, weight, reason)));
    true
}

/// Dedicated path for `@super_ctor` (`super(...)` in Java / `: base(...)` in C#):
/// resolve to base class constructor matching arity.
pub(super) fn link_super_ctor(cx: &Call, edges: &mut Vec<ResolvedEdge>, results: &mut CallResults) {
    let &Call { file, ref line, arg_count, call_labels, src_sym_id, owner_caller, .. } = cx;
    let &File { repo, src_file, file_id, .. } = file;
    let &Repo {
        sym_by_id, methods_by_class_id, resolved_bases_by_sym_id, swift_targets,
        swift_sigs,
        ..
    } = repo;
    if src_file.language == Language::Ruby {
        link_ruby_new_of_self(cx, &[], edges);
        results.set(CallResult::NoMember);
        return;
    }
    if let Some((owner, _)) = owner_caller
        .rsplit_once_cc()
        .or_else(|| owner_caller.rsplit_once('.'))
    {
        if let Some(cls) = repo.class_at(*file_id, owner, *line) {
            if let Some(bases) = resolved_bases_by_sym_id.get(&cls.id) {
                for &base_id in bases {
                    let Some(base_cls) = sym_by_id.get(&base_id) else {
                        continue;
                    };
                    let ctor_key = match src_file.language {
                        Language::Php => "__construct",
                        Language::Swift => "init",
                        _ => base_cls.name(),
                    };
                    if let Some(ctors) =
                        methods_by_class_id.get(&(base_id, ctor_key))
                    {
                        let mut picked: Vec<(&ResolverSymbol, f64, &'static str)> =
                            ctors.iter().filter(|s| !cx.closed_here(s)).map(|s| (*s, 0.94, "super_ctor")).collect();
                        if let (Language::Swift, Some(call)) = (src_file.language, call_labels) {
                            swift_pick_overloads(&mut picked, call, &swift_sigs, &swift_targets);
                        }
                        for (dst, weight, reason) in picked {
                            if arg_count.map_or(true, |k| dst.matches_arity(k))
                                && Some(dst.id) != src_sym_id
                            {
                                edges.push(ResolvedEdge {
                                    src_file_id: *file_id,
                                    dst_file_id: dst.file_id,
                                    src_symbol_id: src_sym_id,
                                    dst_symbol_id: Some(dst.id),
                                    kind: EdgeKind::Calls,
                                    weight,
                                    line: Some(*line),
                                    detail: Cow::Borrowed(reason),
                                });
                            }
                        }
                    }
                }
            }
        }
    }
    results.set(CallResult::NoMember);
}

/// Swift `.foo(...)`: a static member or enum case of the contextual type. `@implicit:T`
/// when the code names the type (`let x: T = .foo()`); otherwise, or when `T` has no
/// such member here, the one static member or enum case called `foo` among the repo's
/// Swift types, if there is only one.
pub(super) fn link_implicit_member(
    cx: &Call,
    hint: &str,
    edges: &mut Vec<ResolvedEdge>,
    results: &mut CallResults,
) {
    let &Call { file, ref callee_name, ref line, call_labels, src_sym_id, src_is_test, .. } = cx;
    let &File { repo, file_id, .. } = file;
    let &Repo {
        file_by_id, sym_by_file_qname, syms_by_name, swift_targets, swift_sigs, swift_enum_cases,
        swift_inits_by_label,
        ..
    } = repo;
    let hint = hint.strip_prefix(':');
    // `.init(path: p, line: 1)` with no named contextual type: the initializers whose
    // labels fit the call, when they all belong to one type.
    if callee_name.as_str() == "init" && hint.is_none() {
        let Some(call) = call_labels else {
            results.set(CallResult::NoType);
            return;
        };
        let first = call.trim_start_matches('^').split(',').next().unwrap_or("");
        let first = first.split(':').next().unwrap_or("");
        if first.is_empty() || first == "_" || first == "{" {
            results.set(CallResult::NoType);
            return;
        }
        let mut hits: Vec<(&ResolverSymbol, f64, &'static str)> = swift_inits_by_label
            .get(first)
            .into_iter()
            .flatten()
            .copied()
            .filter(|s| {
                Some(s.id) != src_sym_id
                    && !cx.closed_here(s)
                    && (src_is_test
                        || !(s.is_test || file_by_id.get(&s.file_id).is_some_and(|f| f.is_test)))
            })
            .map(|s| (s, 0.75, "implicit_init"))
            .collect();
        swift_pick_overloads(&mut hits, call, &swift_sigs, &swift_targets);
        // The caller's own module first.
        if hits.iter().any(|(s, _, _)| swift_targets.get(&s.file_id) == swift_targets.get(file_id)) {
            hits.retain(|(s, _, _)| swift_targets.get(&s.file_id) == swift_targets.get(file_id));
        }
        fn owner(s: &ResolverSymbol) -> Option<&str> {
            s.qualified_name().rsplit_once_cc().map(|(o, _)| o)
        }
        let one_type = hits.first().and_then(|(s, _, _)| {
            let o = owner(s)?;
            let f = s.file_id;
            hits.iter()
                .all(|(h, _, _)| owner(h) == Some(o) && swift_targets.get(&h.file_id) == swift_targets.get(&f))
                .then_some((o, f))
        });
        if let Some((owner_q, owner_fid)) = one_type {
            let mut dsts: Vec<&ResolverSymbol> = hits.iter().map(|(s, _, _)| *s).collect();
            if let Some(ty) = sym_by_file_qname.get(&(owner_fid, owner_q)) {
                if repo.is_class_like(ty) {
                    dsts.push(*ty);
                }
            }
            for dst in dsts {
                edges.push(ResolvedEdge {
                    src_file_id: *file_id,
                    dst_file_id: dst.file_id,
                    src_symbol_id: src_sym_id,
                    dst_symbol_id: Some(dst.id),
                    kind: EdgeKind::Calls,
                    weight: 0.75,
                    line: Some(*line),
                    detail: Cow::Borrowed("implicit_init"),
                });
            }
        }
        results.set(CallResult::NoType);
        return;
    }
    let mut hits: Vec<(&ResolverSymbol, f64, &'static str)> = syms_by_name
        .get(callee_name.as_str())
        .into_iter()
        .flatten()
        .copied()
        .filter(|s| {
            s.kind == SymbolKind::Method
                && swift_sigs
                    .get(&s.id)
                    .is_some_and(|g| g.bits & crate::swift_args::S_STATIC != 0)
        })
        .chain(swift_enum_cases.get(callee_name.as_str()).into_iter().flatten().copied())
        .filter(|s| {
            swift_targets.contains_key(&s.file_id)
                && Some(s.id) != src_sym_id
                && (src_is_test
                    || !(s.is_test
                        || file_by_id.get(&s.file_id).is_some_and(|f| f.is_test)))
        })
        .map(|s| (s, 0.80, "implicit_member"))
        .collect();
    if let Some(ty) = hint {
        let owned_by = |s: &ResolverSymbol| {
            s.qualified_name()
                .rsplit_once_cc()
                .is_some_and(|(owner, _)| owner.rsplit_cc().next() == Some(ty))
        };
        if hits.iter().any(|(s, _, _)| owned_by(s)) {
            hits.retain(|(s, _, _)| owned_by(s));
            for h in hits.iter_mut() {
                h.1 = 0.92;
            }
        }
    }
    if let Some(call) = call_labels {
        swift_pick_overloads(&mut hits, call, &swift_sigs, &swift_targets);
    }
    if let [(dst, weight, reason)] = hits.as_slice() {
        edges.push(ResolvedEdge {
            src_file_id: *file_id,
            dst_file_id: dst.file_id,
            src_symbol_id: src_sym_id,
            dst_symbol_id: Some(dst.id),
            kind: EdgeKind::Calls,
            weight: *weight,
            line: Some(*line),
            detail: Cow::Borrowed(reason),
        });
    }
    results.set(CallResult::NoType);
}
