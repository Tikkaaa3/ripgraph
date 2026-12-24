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
            classes.entry((namespace, part.qualified_name(), part.type_params)).or_default().push(part);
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
}

impl<'a> ClassMembers<'a> {
    pub(super) fn new(partial: PartialClasses) -> Self {
        Self { by_class: HashMap::new(), partial }
    }

    pub(super) fn partial(&self) -> &PartialClasses {
        &self.partial
    }

    pub(super) fn add(&mut self, class: i64, member: &'a ResolverSymbol) {
        self.by_class.entry((self.partial.main_part(class), member.name())).or_default().push(member);
    }

    pub(super) fn get<'s>(&'s self, &(class, name): &(i64, &'s str)) -> Option<&'s Vec<&'a ResolverSymbol>> {
        self.by_class.get(&(self.partial.main_part(class), name))
    }

    pub(super) fn contains_key(&self, key: &(i64, &str)) -> bool {
        self.get(key).is_some()
    }
}
