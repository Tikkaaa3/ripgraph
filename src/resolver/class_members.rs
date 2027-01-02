//! The members of each class, those of a C# `partial` class from all its files.

use super::*;

/// The C# classes that are split over several declarations. One part stands for the class.
#[derive(Default)]
pub(super) struct PartialClasses {
    parts: Vec<Vec<i64>>,
    main: HashMap<i64, i64>,
}

impl PartialClasses {
    pub(super) fn new(
        symbols: &[ResolverSymbol],
        file_by_id: &HashMap<i64, &FileRecord>,
        declared: &DeclaredPackages,
    ) -> Self {
        let mut classes: HashMap<(Option<&str>, &str, u8), Vec<&ResolverSymbol>> = HashMap::new();
        for part in symbols.iter().filter(|s| s.is_partial) {
            let namespace = declared.get(&part.file_id).map(|n| &**n);
            classes.entry((namespace, part.qualified_name(), part.type_param_count())).or_default().push(part);
        }
        let mut out = Self::default();
        for parts in classes.into_values().filter(|parts| parts.len() > 1) {
            // `Policy.cs` next to `Policy.Execute.cs`.
            let has_its_file = |part: &&&ResolverSymbol| {
                let stem = file_by_id.get(&part.file_id).and_then(|f| Path::new(&f.path).file_stem());
                stem.is_some_and(|stem| stem == part.name())
            };
            let main = parts.iter().find(has_its_file).unwrap_or(&parts[0]).id;
            out.main.extend(parts.iter().map(|part| (part.id, main)));
            out.parts.push(parts.iter().map(|part| part.id).collect());
        }
        out
    }

    /// The part that stands for the class.
    pub(super) fn main_part(&self, class: i64) -> i64 {
        self.main.get(&class).copied().unwrap_or(class)
    }

    /// Gives every part the classes that any of them lists.
    pub(super) fn share(&self, related: &mut HashMap<i64, Vec<i64>>) {
        for parts in &self.parts {
            let mut all: Vec<i64> = Vec::new();
            for id in parts.iter().filter_map(|part| related.get(part)).flatten() {
                if !all.contains(id) {
                    all.push(*id);
                }
            }
            if !all.is_empty() {
                related.extend(parts.iter().map(|part| (*part, all.clone())));
            }
        }
    }

    /// Adds the other parts of the classes in the set.
    pub(super) fn complete(&self, classes: &mut HashSet<i64>) {
        for parts in &self.parts {
            if parts.iter().any(|part| classes.contains(part)) {
                classes.extend(parts);
            }
        }
    }
}

/// The members of each class by name.
pub(super) struct ClassMembers<'a> {
    by_class: HashMap<(i64, &'a str), Vec<&'a ResolverSymbol>>,
    partial: PartialClasses,
    /// C#: `Policy` and `Policy<TResult>` in one file. Python: see `PyLocals::twins`.
    twins: HashMap<(i64, &'a str), Vec<&'a ResolverSymbol>>,
}

impl<'a> ClassMembers<'a> {
    pub(super) fn new(
        symbols: &'a [ResolverSymbol],
        syms_by_file_name: &SymsByFileName<'a>,
        file_by_id: &HashMap<i64, &FileRecord>,
        declared: &DeclaredPackages,
        py_locals: &PyLocals<'a>,
    ) -> Self {
        let mut twins = py_locals.twins().clone();
        for class in symbols.iter().filter(|s| s.type_param_count() > 0 && is_class_like(file_by_id, s)) {
            let same_name = syms_by_file_name.get(&(class.file_id, class.name())).into_iter().flatten().copied();
            let same_name: Vec<_> = same_name
                .filter(|s| s.qualified_name() == class.qualified_name() && is_class_like(file_by_id, s))
                .collect();
            if same_name.len() > 1 {
                twins.insert((class.file_id, class.qualified_name()), same_name);
            }
        }
        Self { by_class: HashMap::new(), partial: PartialClasses::new(symbols, file_by_id, declared), twins }
    }

    /// Of several classes with this name in a file, the one around the line.
    pub(super) fn twin_at(&self, file: i64, name: &str, line: usize) -> Option<&'a ResolverSymbol> {
        self.twins.get(&(file, name))?.iter().copied().find(|class| class.spans(line))
    }

    /// Of several classes with this name in a file, the one with so many type parameters.
    pub(super) fn twin_with(&self, file: i64, name: &str, type_params: u8) -> Option<&'a ResolverSymbol> {
        self.twins.get(&(file, name))?.iter().copied().find(|class| class.type_param_count() == type_params)
    }

    pub(super) fn partial(&self) -> &PartialClasses {
        &self.partial
    }

    pub(super) fn add(&mut self, class: i64, member: &'a ResolverSymbol) {
        self.add_as(class, member.name(), member);
    }

    pub(super) fn add_as(&mut self, class: i64, name: &'a str, member: &'a ResolverSymbol) {
        self.by_class.entry((self.partial.main_part(class), name)).or_default().push(member);
    }

    pub(super) fn get<'s>(&'s self, &(class, name): &(i64, &'s str)) -> Option<&'s Vec<&'a ResolverSymbol>> {
        self.by_class.get(&(self.partial.main_part(class), name))
    }

    pub(super) fn contains_key(&self, key: &(i64, &str)) -> bool {
        self.get(key).is_some()
    }
}

/// C#: of the classes with one name, those of the file's namespace, or else of the nearest one around
/// it. All of them stay if there is none: a `using` can bring any of them.
pub(super) fn keep_nearest_namespace_csharp(classes: &mut Vec<&ResolverSymbol>, file: i64, declared: &DeclaredPackages) {
    let namespace_of = |file: i64| declared.get(&file).map(|n| &**n);
    let mut namespace = namespace_of(file).filter(|_| classes.len() > 1);
    while let Some(near) = namespace {
        if classes.iter().any(|s| namespace_of(s.file_id) == Some(near)) {
            classes.retain(|s| namespace_of(s.file_id) == Some(near));
            return;
        }
        namespace = near.rsplit_once('.').map(|(around, _)| around);
    }
}

/// How many types each row of `supertypes` names in C#, for the class and for its base, from the rows
/// that the parser wrote about generic ones (`parser::CSHARP_BASE`).
pub(super) fn named_types_of_bases<'a>(
    supertypes: &'a [(i64, String, String)],
    mut generic: HashMap<(i64, &'a str, &'a str), Vec<(u8, u8)>>,
) -> Vec<(u8, u8)> {
    if generic.is_empty() {
        return Vec::new();
    }
    // `Cache : Policy` and `Cache<T> : Policy<T>` in one file are two equal rows.
    let counts = supertypes.iter().map(|(file, class, base)| {
        generic.get_mut(&(*file, class.as_str(), base.as_str())).and_then(Vec::pop).unwrap_or((0, 0))
    });
    counts.collect()
}
