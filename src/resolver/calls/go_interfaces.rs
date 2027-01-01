//! Go: which methods a call of an interface's method reaches. The code never says which types have the methods of an
//! interface, so what they take and give is compared.

use super::go::GoType;
use super::*;
use crate::go_types::{same_shape, shape_number};

/// A method that a call can reach.
struct Target<'a> {
    method: &'a ResolverSymbol,
    /// The type that leads to it: the one that has the method, or one with that type in it.
    of: &'a ResolverSymbol,
}

/// What is known of the methods that calls asked for.
#[derive(Default)]
pub(in crate::resolver) struct GoTargets<'a> {
    /// By the interface and the name of the method.
    targets: std::sync::RwLock<HashMap<(i64, &'a str), std::sync::Arc<[Target<'a>]>>>,
    /// What each method takes and gives.
    shapes: std::sync::RwLock<crate::graph::IdMap<u32>>,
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

    /// Whether a type has all of these methods. One that only a library could give it counts as missing: of 544 such types
    /// in prometheus none fitted.
    fn go_has_all(&self, ty: &ResolverSymbol, needed: &[&ResolverSymbol]) -> bool {
        let has = |needed: &&ResolverSymbol| self.go_methods(ty.file_id, ty.name(), needed.name()).0.iter().any(|method| self.go_fits(method, needed));
        needed.iter().all(has)
    }

    /// Whether a method is the one that an interface asks for. A name with a small letter belongs to its package.
    fn go_fits(&self, method: &ResolverSymbol, needed: &ResolverSymbol) -> bool {
        same_shape(self.go_shape(method), self.go_shape(needed)) && (needed.exported || self.go.package_of(method.file_id) == self.go.package_of(needed.file_id))
    }

    fn go_shape(&self, method: &ResolverSymbol) -> u32 {
        if let Some(known) = self.go_targets.shapes.read().unwrap_or_else(|e| e.into_inner()).get(&method.id) {
            return *known;
        }
        let shape = self.go_shapes.get(&method.id).map_or(0, |shape| shape_number(shape, |name| self.go_name_of(name, method.file_id)));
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
            if method.kind == SymbolKind::Method && self.go.package_of(method.file_id).is_some() && self.go_fits(method, needed) {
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
            if self.go_has_all(of, all) {
                targets.push(Target { method, of });
                if !self.path_of(of).ends_with("_test.go") {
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

    /// Whether the code around the call can meet a value of a type: what tests declare stays in their package.
    fn go_sees_type(&self, ty: &ResolverSymbol) -> bool {
        let File { repo, src_file, .. } = self.file;
        match repo.path_of(ty).ends_with("_test.go") {
            true => src_file.path.ends_with("_test.go") && repo.go.package_of(ty.file_id) == repo.go.package_of(src_file.id),
            false => self.src_is_test || !repo.file_by_id.get(&ty.file_id).is_some_and(|f| f.is_test),
        }
    }
}

/// The methods that a call of an interface's method can reach. A struct with another in it overrides nothing.
pub(super) fn add_go_targets<'a>(cx: &Call<'_, 'a>, found: &mut Found<'a>) {
    let Some(needed) = found.resolved.iter().map(|(s, ..)| *s).find(|s| s.is_abstract) else { return };
    let Some(interface) = cx.go_interface(found, needed) else { return };
    let targets = cx.file.repo.targets_of(interface, needed);
    let mut methods: Vec<&ResolverSymbol> = Vec::new();
    for Target { method, of } in targets.iter() {
        if cx.go_sees_type(of) && Some(method.id) != cx.src_sym_id && !methods.iter().any(|known| known.id == method.id) {
            methods.push(method);
        }
    }
    if methods.len() > 10 {
        found.overrides_left_out = true;
    } else {
        found.resolved.extend(methods.into_iter().map(|method| (method, 0.78, "polymorphic_override")));
    }
}
