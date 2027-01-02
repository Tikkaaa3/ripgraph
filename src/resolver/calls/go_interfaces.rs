//! Go: which methods a call of an interface's method reaches. The code never says which types have the methods of an
//! interface, so what they take and give is compared.

use super::go::GoType;
use super::*;
use crate::go_types::{is_builtin, is_word_of_type, same_shape, shape_of, Shape};

/// A method that a call can reach.
struct Target<'a> {
    method: &'a ResolverSymbol,
    /// The type that leads to it: the one that has the method, or one with that type in it.
    of: &'a ResolverSymbol,
    /// Not when the type arguments decide: `At() Bucket[float64]` for an `Iterator[BC]` with `At() Bucket[BC]`.
    is_sure: bool,
}

/// What is known of the methods that calls asked for.
#[derive(Default)]
pub(in crate::resolver) struct GoTargets<'a> {
    /// By the interface and the name of the method.
    targets: std::sync::RwLock<HashMap<(i64, &'a str), std::sync::Arc<[Target<'a>]>>>,
    /// What each method takes and gives.
    shapes: std::sync::RwLock<crate::graph::IdMap<Option<Shape>>>,
}

impl<'a> Repo<'a> {
    /// The methods that an interface and the ones in it declare.
    fn go_methods_of_interface(&self, interface: &ResolverSymbol) -> Vec<&'a ResolverSymbol> {
        let mut interfaces = vec![(interface.file_id, interface.name())];
        let mut methods = Vec::new();
        let mut at = 0;
        while let Some(&(file, name)) = interfaces.get(at) {
            at += 1;
            methods.extend(self.go.declared_in(file, name));
            for (_, ty) in self.go_embedded(file, name, 0) {
                if let GoType::Repo { file, name, .. } = ty {
                    if !interfaces.contains(&(file, name)) {
                        interfaces.push((file, name));
                    }
                }
            }
        }
        methods
    }

    /// Whether a type has all of these methods, and whether that is sure. One that only a library could give it counts as
    /// missing: of 544 such types in prometheus none fitted.
    fn go_has_all(&self, ty: &ResolverSymbol, needed: &[&ResolverSymbol]) -> Option<bool> {
        let has = |needed: &&ResolverSymbol| self.go_methods(ty.file_id, ty.name(), needed.name()).0.iter().filter_map(|method| self.go_fits(method, needed)).max();
        needed.iter().map(has).try_fold(true, |sure, fits| fits.map(|fits| sure && fits))
    }

    /// Whether a method is the one that an interface asks for, and whether that is sure. A name with a small letter belongs
    /// to its package.
    fn go_fits(&self, method: &ResolverSymbol, needed: &ResolverSymbol) -> Option<bool> {
        let is_visible = needed.exported || self.go.package_of(method.file_id) == self.go.package_of(needed.file_id);
        same_shape(self.go_shape(method), self.go_shape(needed)).filter(|_| is_visible)
    }

    fn go_shape(&self, method: &ResolverSymbol) -> Option<Shape> {
        if let Some(known) = self.go_targets.shapes.read().unwrap_or_else(|e| e.into_inner()).get(&method.id) {
            return *known;
        }
        let is_type = |name: &str| !self.go_types(None, name, method.file_id).is_empty();
        let name_of = |name: &str| match name.contains('/') || name.starts_with(|c: char| c.is_ascii_digit()) || is_builtin(name) || is_word_of_type(name) || is_type(name) {
            true => self.go_name_of(name, method.file_id),
            // `BC` in `type Iterator[BC Count] interface { At() Bucket[BC] }`
            false => "?".to_string(),
        };
        let shape = self.go_shapes.get(&method.id).and_then(|shape| shape_of(shape, name_of));
        self.go_targets.shapes.write().unwrap_or_else(|e| e.into_inner()).insert(method.id, shape);
        shape
    }

    fn targets_of(&self, interface: &ResolverSymbol, needed: &'a ResolverSymbol) -> std::sync::Arc<[Target<'a>]> {
        let (cache, key) = (&self.go_targets.targets, (interface.id, needed.name()));
        if let Some(known) = cache.read().unwrap_or_else(|e| e.into_inner()).get(&key) {
            return known.clone();
        }
        let all = self.go_methods_of_interface(interface);
        let mut targets = Vec::new();
        for &method in self.syms_by_name.get(needed.name()).into_iter().flatten() {
            if method.kind == SymbolKind::Method && self.go.package_of(method.file_id).is_some() && self.go_fits(method, needed).is_some() {
                self.add_go_target(method, &all, &mut targets);
            }
        }
        let targets: std::sync::Arc<[Target]> = targets.into();
        cache.write().unwrap_or_else(|e| e.into_inner()).insert(key, targets.clone());
        targets
    }

    /// Adds a method if its type has all methods of the interface, or a type that gets it from there.
    fn add_go_target(&self, method: &'a ResolverSymbol, all: &[&ResolverSymbol], targets: &mut Vec<Target<'a>>) {
        let Some((name, _)) = method.qualified_name().rsplit_once_cc() else { return };
        let mut types: Vec<&ResolverSymbol> = self.go.types_named(method.file_id, name).collect();
        let mut at = 0;
        while let Some(&of) = types.get(at) {
            at += 1;
            // A type around it may have its own method of that name.
            if !self.go_methods(of.file_id, of.name(), method.name()).0.iter().any(|own| own.id == method.id) {
                continue;
            }
            if let Some(is_sure) = self.go_has_all(of, all) {
                targets.push(Target { method, of, is_sure });
                if !is_go_test(self.path_of(of)) {
                    return;
                }
            }
            let around = self.resolved_subs_by_sym_id.get(&of.id).into_iter().flatten().filter_map(|id| self.sym_by_id.get(id).copied());
            for ty in around.filter(|ty| ty.kind == SymbolKind::Struct) {
                if !types.iter().any(|known| known.id == ty.id) {
                    types.push(ty);
                }
            }
        }
    }
}

impl<'a> Call<'_, 'a> {
    /// The interface that the call goes through: the type of the receiver, or one in that struct.
    fn go_interface(&self, found: &Found<'a>, needed: &ResolverSymbol) -> Option<&'a ResolverSymbol> {
        let repo = self.file.repo;
        let mut types: Vec<i64> = found.dispatch_class_id.into_iter().collect();
        let mut at = 0;
        while let Some(&id) = types.get(at) {
            at += 1;
            let ty = repo.sym_by_id.get(&id).copied()?;
            let has_it = || repo.go_methods(ty.file_id, ty.name(), needed.name()).0.iter().any(|method| method.id == needed.id);
            if ty.kind == SymbolKind::Interface && has_it() {
                return Some(ty);
            }
            let inner = repo.resolved_bases_by_sym_id.get(&id).into_iter().flatten().filter(|id| !types.contains(id));
            let inner: Vec<i64> = inner.copied().collect();
            types.extend(inner);
        }
        None
    }

    /// Whether the code around the call can meet a value of a type: what tests declare stays in their package. `None` for one
    /// that only another program hands to it, and `Some(false)` for one of the other test package in the folder.
    fn go_sees_type(&self, ty: &ResolverSymbol) -> Option<bool> {
        let File { repo, src_file, .. } = self.file;
        let path = repo.path_of(ty);
        if !is_go_test(path) {
            return (self.src_is_test || !repo.file_by_id.get(&ty.file_id).is_some_and(|f| f.is_test)).then_some(true);
        }
        let is_near = is_go_test(&src_file.path) && crate::open_calls::folder(path) == crate::open_calls::folder(&src_file.path);
        is_near.then(|| repo.go.package_of(ty.file_id) == repo.go.package_of(src_file.id))
    }
}

/// The methods that a call of an interface's method can reach. A struct with another in it overrides nothing.
pub(super) fn add_go_targets<'a>(cx: &Call<'_, 'a>, found: &mut Found<'a>) {
    let Some(needed) = found.resolved.iter().map(|(s, ..)| *s).find(|s| s.is_abstract) else { return };
    let Some(interface) = cx.go_interface(found, needed) else { return };
    let repo = cx.file.repo;
    let targets = repo.targets_of(interface, needed);
    let is_in_test = is_go_test(&cx.file.src_file.path);
    let (mut methods, mut further): (Vec<&ResolverSymbol>, Vec<&ResolverSymbol>) = Default::default();
    for Target { method, of, is_sure } in targets.iter() {
        let sees = cx.go_sees_type(of);
        // `type testDB struct { *tsdb.DB }` in a test leads to a method that is none of the test.
        let is_wrapped = sees.is_none() && !is_in_test && !repo.file_by_id.get(&method.file_id).is_some_and(|f| f.is_test);
        if Some(method.id) == cx.src_sym_id {
            found.only_elsewhere |= sees.is_some();
        } else if sees.is_some() && !is_sure {
            found.overrides_left_out = true;
        } else if sees == Some(true) {
            methods.push(method);
        } else if sees.is_some() || is_wrapped {
            further.push(method);
        } else {
            found.only_elsewhere |= !is_in_test;
        }
    }
    let mut known: HashSet<i64> = HashSet::new();
    methods.retain(|method| known.insert(method.id));
    further.retain(|method| known.insert(method.id));
    if methods.len() + further.len() > 10 {
        found.only_elsewhere |= !further.is_empty();
        further.clear();
    }
    if methods.len() > 10 {
        found.overrides_left_out = true;
    } else {
        found.resolved.extend(methods.into_iter().chain(further).map(|method| (method, 0.78, "polymorphic_override")));
    }
}
