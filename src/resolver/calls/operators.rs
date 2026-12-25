//! C++ operators on objects: `fee + other`, `script << OP_1`, `rows[i]`, `less(a, b)`.

use super::*;

impl<'a> Call<'_, 'a> {
    /// The class of an operand: `=CScript` names it, `block.header` leads to it.
    fn cpp_operand_class(&self, operand: &str, barrel_cache: &mut BarrelCache) -> Option<&'a ResolverSymbol> {
        let ty = match operand.strip_prefix('=') {
            Some(class) => class.to_string(),
            None if operand.is_empty() => return None,
            None => self.cpp_type_of(operand, barrel_cache)?,
        };
        let ty = self.file.cpp_class_of_alias(&ty).unwrap_or(ty);
        if ty.starts_with("std::") {
            return None;
        }
        let class = ty.split('<').next()?.rsplit_cc().next()?;
        let found = self.cpp_class_named(class)?;
        // Each list has a `const_iterator`, also one of the library.
        let list = found.qualified_name().rsplit_once_cc().map_or("", |(list, _)| list);
        (!class.ends_with("iterator") || self.owner_caller.starts_with(list)).then_some(found)
    }

    /// The operators of that name for the operands: members of the class of the left one, and the
    /// functions beside it that take one of the two.
    fn cpp_operators(&self, name: &str, operands: [Option<&'a ResolverSymbol>; 2], count: u8) -> Vec<&'a ResolverSymbol> {
        let repo = self.file.repo;
        let [left, right] = operands;
        let mut hits: Vec<&ResolverSymbol> = Vec::new();
        let members = |class: &ResolverSymbol, count: u8| {
            let own = repo.methods_by_class_id.get(&(class.id, name)).into_iter().flatten().copied();
            let own: Vec<_> = own.filter(|s| s.takes(count)).collect();
            // A class has its own `=`, declared or not.
            if own.is_empty() && name != "operator=" { repo.resolve_method_in_base_ids(class.id, name, |s| s.takes(count)) } else { own }
        };
        hits.extend(left.into_iter().flat_map(|class| members(class, count)));
        // `friend bool operator==(const Fee& a, const Fee& b)` takes the left operand too.
        if hits.is_empty() {
            hits.extend([left, right].into_iter().flatten().flat_map(|class| members(class, count + 1)));
        }
        let mut names: Vec<&str> = Vec::new();
        for class in [left, right].into_iter().flatten() {
            names.push(class.name());
            names.extend(self.file.recv_types.above(class.name()).iter().copied());
        }
        let free = self.cpp_visible_named(name).into_iter().filter(|s| s.takes(count + 1));
        hits.extend(free.filter(|s| {
            repo.cpp_operator_params.get(&s.id).is_some_and(|words| words.iter().any(|word| names.contains(&word.as_str())))
        }));
        hits.sort_by_key(|s| s.id);
        hits.dedup_by_key(|s| s.id);
        hits
    }
}

/// `@op:fee|other` with the name of the operator.
pub(super) fn link_operator(
    cx: &Call,
    operands: &str,
    barrel_cache: &mut BarrelCache,
    edges: &mut Vec<ResolvedEdge>,
    results: &mut CallResults,
) {
    // Nothing says that an operator without a link is one of the repo.
    results.set(CallResult::Reference);
    let (left, right) = operands.split_once('|').unwrap_or((operands, ""));
    let operands = [cx.cpp_operand_class(left, barrel_cache), cx.cpp_operand_class(right, barrel_cache)];
    if operands.iter().all(|class| class.is_none()) {
        return;
    }
    let name = cx.callee_name.as_str();
    let count = cx.arg_count.unwrap_or(1);
    let mut hits = cx.cpp_operators(name, operands, count);
    if hits.is_empty() {
        // C++20 makes `a != b` of `==`, and `a < b` of `<=>`.
        let from = match name {
            "operator!=" => "operator==",
            "operator<" | "operator>" | "operator<=" | "operator>=" => "operator<=>",
            _ => return,
        };
        hits = cx.cpp_operators(from, operands, count);
    }
    if hits.is_empty() || hits.len() > cpp::MOST_CONSTRUCTORS {
        return;
    }
    for dst in hits.into_iter().filter(|dst| !cx.closed_here(dst)) {
        edges.push(ResolvedEdge {
            src_file_id: *cx.file.file_id,
            dst_file_id: dst.file_id,
            src_symbol_id: cx.src_sym_id,
            dst_symbol_id: Some(dst.id),
            kind: EdgeKind::Calls,
            weight: 0.75,
            line: Some(cx.line),
            detail: Cow::Borrowed("cpp_operator"),
        });
    }
}
