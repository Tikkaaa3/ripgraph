//! Rust: the name of a type as far as calls on a value of it go, and what its cells and lists hold.

/// Types that a call goes through: `Option<Foo>` and `&Arc<Foo>` are written down as `Foo`.
fn is_transparent(name: &str) -> bool {
    matches!(
        name,
        "Option" | "Result" | "Arc" | "Rc" | "Box" | "Pin" | "Cow" | "MutexGuard" | "RwLockReadGuard" | "RwLockWriteGuard"
            | "RefMut" | "LazyLock" | "LazyCell" | "Lazy" | "ManuallyDrop"
    )
}

fn is_cell(name: &str) -> bool {
    matches!(name, "RefCell" | "Cell" | "Mutex" | "RwLock" | "OnceCell" | "OnceLock" | "Weak")
}

fn is_list(name: &str) -> bool {
    matches!(name, "Vec" | "VecDeque" | "LinkedList" | "HashSet" | "BTreeSet" | "BinaryHeap")
}

fn is_map(name: &str) -> bool {
    matches!(name, "HashMap" | "BTreeMap")
}

/// `(Unit,Shell` for `Unit, Shell`. `_` stands for a type without a name and for a tuple in a tuple.
fn tuple(parts: &str) -> Option<String> {
    let mut rest = parts;
    let mut names = Vec::new();
    while !rest.trim().is_empty() && names.len() < 4 {
        let end = find_outside(rest, ',');
        let name = type_name(&rest[..end.unwrap_or(rest.len())]);
        names.push(if name.is_empty() || name.contains('(') { "_".to_string() } else { name });
        rest = end.map_or("", |end| &rest[end + 1..]);
    }
    names.iter().any(|name| name != "_").then(|| format!("({}", names.join(",")))
}

/// Part number `at` of a tuple.
fn part(tuple: &str, at: usize) -> Option<String> {
    tuple.strip_prefix('(')?.split(',').nth(at).filter(|part| *part != "_").map(str::to_string)
}

/// Where the first `sign` outside of brackets is.
fn find_outside(text: &str, sign: char) -> Option<usize> {
    let mut depth = 0usize;
    let mut before = ' ';
    for (at, c) in text.char_indices() {
        if c == sign && depth == 0 {
            return Some(at);
        }
        match c {
            '<' | '(' | '[' => depth += 1,
            '>' if before != '-' => depth = depth.saturating_sub(1),
            ')' | ']' => depth = depth.saturating_sub(1),
            _ => {}
        }
        before = c;
    }
    None
}

/// The last name of a type: `Shell` for `&mut Option<cargo::Shell>`. A cell and a list stay, in front of what
/// they hold: `RefCell<Shell`, `Vec<Shell`, `Iterator<Shell`. A tuple is `(Shell,Unit`, and a map a list
/// of those: `HashMap<(Unit,Shell`. Empty for a type without a name.
pub(crate) fn type_name(raw: &str) -> String {
    let mut held_by = String::new();
    let mut ty = raw.trim();
    for _ in 0..8 {
        ty = ty.trim_start_matches(['&', '*']).trim_start();
        if ty.starts_with('\'') {
            ty = ty.split_once(char::is_whitespace).map_or("", |(_, rest)| rest.trim_start());
        }
        for word in ["mut ", "const ", "dyn ", "impl "] {
            ty = ty.strip_prefix(word).unwrap_or(ty).trim_start();
        }
        if ty.starts_with(['&', '*', '\'']) || ty.starts_with("dyn ") {
            continue;
        }
        // `(dyn Read + Send)`
        if let Some(inner) = ty.strip_prefix('(').and_then(|ty| ty.strip_suffix(')')) {
            if inner.trim().is_empty() {
                return String::new();
            }
            if find_outside(inner, ',').is_some() {
                return tuple(inner).map_or(String::new(), |tuple| held_by + &tuple);
            }
            ty = inner.trim();
            continue;
        }
        if let Some(inner) = ty.strip_prefix('[').and_then(|ty| ty.strip_suffix(']')) {
            held_by.push_str("Vec<");
            ty = inner[..find_outside(inner, ';').unwrap_or(inner.len())].trim();
            continue;
        }
        ty = ty[..find_outside(ty, '+').unwrap_or(ty.len())].trim();
        // A closure is only called: `impl Fn(&str) -> Shell` is what it gives.
        if let Some(gives) = ty.split_once("->").filter(|(closure, _)| ["Fn(", "FnMut(", "FnOnce(", "fn("].iter().any(|kind| closure.starts_with(kind))) {
            ty = gives.1.trim();
            continue;
        }
        let path = ty.split(['<', '(']).next().unwrap_or(ty).trim().trim_end_matches("::");
        let name = path.rsplit("::").next().unwrap_or(path).trim();
        let is_name = name.starts_with(|c: char| c.is_alphabetic() || c == '_') && name.chars().all(|c| c.is_alphanumeric() || c == '_');
        if !is_name {
            return String::new();
        }
        let given = ty[path.len()..].trim().trim_start_matches("::");
        let Some(mut given) = given.strip_prefix('<').and_then(|given| given.strip_suffix('>')) else {
            return held_by + name;
        };
        // `Ref<'_, T>`: `Ref<T>` is mostly a type of the program itself.
        let has_lifetime = given.trim_start().starts_with('\'');
        if has_lifetime {
            given = find_outside(given, ',').map_or("", |at| given[at + 1..].trim());
        }
        let first = given[..find_outside(given, ',').unwrap_or(given.len())].trim();
        let next = if is_transparent(name) || name == "Ref" && has_lifetime {
            first
        } else if is_cell(name) || is_list(name) {
            held_by.push_str(name);
            held_by.push('<');
            first
        } else if is_map(name) {
            held_by.push_str(name);
            held_by.push('<');
            return tuple(given).map_or(String::new(), |entry| held_by + &entry);
        } else if let Some(item) = given.split_once("Item").and_then(|(_, item)| item.trim_start().strip_prefix('=')).filter(|_| name.ends_with("Iterator")) {
            held_by.push_str("Iterator<");
            item.trim()
        } else if name.ends_with("Result") {
            // `type CargoResult<T> = Result<T, Error>`: the resolver looks for the alias.
            held_by.push_str(name);
            held_by.push('<');
            first
        } else {
            return held_by + name;
        };
        if next.is_empty() {
            return held_by.trim_end_matches('<').to_string();
        }
        ty = next;
    }
    String::new()
}

/// Behind the name of a type parameter and of each of its traits: `S+Read+Sink+`. After `open_bounds` only a type parameter
/// has it that has no trait of the repo.
pub(crate) const BOUND: char = '+';

/// What a type parameter with these bounds is for a call on it: `S+Sink+` for `S: Send + Sink`, `Path` for
/// `S: AsRef<Path>` and `Iterator<Unit` for `S: Iterator<Item = Unit>`. What most types have is left out: `S+` for `S: Clone`.
pub(crate) fn bound_type<'t>(parameter: &str, bounds: impl Iterator<Item = &'t str>) -> String {
    let mut bound = format!("{parameter}{BOUND}");
    for of in bounds {
        let (path, given) = of.split_once('<').unwrap_or((of, ""));
        let name = path.rsplit("::").next().unwrap_or(path).trim();
        let is_common = matches!(
            name,
            "Send" | "Sync" | "Sized" | "Unpin" | "Copy" | "Clone" | "Default" | "Debug" | "Display" | "Hash" | "Eq" | "PartialEq"
                | "Ord" | "PartialOrd" | "Any" | "ToString" | "UnwindSafe" | "RefUnwindSafe"
        );
        let held = given.strip_suffix('>').filter(|_| matches!(name, "AsRef" | "AsMut" | "Borrow" | "BorrowMut" | "Into"));
        let ty = type_name(held.unwrap_or(of));
        if is_common || ty.is_empty() || matches!(ty.as_str(), "Fn" | "FnMut" | "FnOnce") {
            continue;
        }
        if ty != name {
            return ty;
        }
        bound.push_str(name);
        bound.push(BOUND);
    }
    bound
}

/// `Vec<Sink` for `Vec<S+Read+Sink+`: a type parameter is the first of its traits that is one of the repo. Without one it
/// is `S+`, which is not the `struct S` of a test.
pub(crate) fn open_bounds(ty: &str, is_trait: impl Fn(&str) -> bool) -> String {
    let in_name = |c: char| c.is_alphanumeric() || c == '_' || c == BOUND;
    let mut opened = String::with_capacity(ty.len());
    for part in ty.split_inclusive(|c: char| !in_name(c)) {
        let names = part.trim_end_matches(|c: char| !in_name(c));
        let parameter = &names[..names.find(BOUND).map_or(names.len(), |at| at + 1)];
        let traits = &names[parameter.len()..];
        opened.push_str(traits.split(BOUND).find(|name| is_trait(name)).unwrap_or(parameter));
        opened.push_str(&part[names.len()..]);
    }
    opened
}

/// `Package` for `CargoResult<Package`, when that is only a name: `type CargoResult<T> = Result<T, Error>`.
pub(crate) fn open_result(ty: &str, is_class: impl Fn(&str) -> bool) -> &str {
    let is_name = |name: &str| name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    let held = ty.split_once('<').filter(|(name, _)| name.ends_with("Result") && is_name(name) && !is_class(name));
    held.map_or(ty, |(_, held)| held)
}

/// Methods of the standard library: a function of that name in the program says nothing about what they give.
pub(crate) fn is_common_step(name: &str) -> bool {
    matches!(
        name,
        "next" | "iter" | "iter_mut" | "into_iter" | "get" | "get_mut" | "pop" | "first" | "last" | "find" | "peek" | "remove" | "nth"
            | "values" | "keys" | "min" | "max" | "collect" | "map" | "filter" | "find_map" | "filter_map" | "flat_map" | "enumerate" | "zip"
            | "rev" | "drain" | "entry" | "or_insert_with" | "or_default" | "or_insert" | "and_then" | "to_string" | "into" | "read" | "write"
    )
}

/// Types of the standard library with a name that no other type of the program shares.
pub(crate) fn is_library_type(ty: &str) -> bool {
    ty.contains('<') || ty.starts_with('(') || matches!(ty, "String" | "PathBuf" | "Path" | "Duration" | "Instant" | "OsString")
}

/// Methods of an iterator, a list or an option that give what these hold to a closure.
pub(crate) fn gives_to_closure(name: &str) -> bool {
    matches!(
        name,
        "map" | "filter" | "for_each" | "any" | "all" | "find" | "find_map" | "filter_map" | "flat_map" | "position" | "take_while"
            | "skip_while" | "map_while" | "inspect" | "partition" | "max_by_key" | "min_by_key" | "max_by" | "min_by" | "try_for_each"
            | "sort_by_key" | "sort_by" | "sort_unstable_by" | "sort_unstable_by_key" | "retain" | "and_then" | "is_some_and" | "is_ok_and"
            | "is_none_or"
    )
}

pub(crate) fn given_to_closure(ty: &str, name: &str) -> Option<String> {
    let (outer, held) = ty.split_once('<')?;
    let is_own = name.starts_with("sort") || name == "retain";
    (if outer == "Iterator" { !is_own } else { is_list(outer) && is_own }).then(|| held.to_string())
}

/// The type in the signature of a function, without type parameters of one letter and lower case types.
pub(crate) fn returned_type(signature: &str) -> Option<String> {
    let function = &signature[signature.find("fn ")? + 3..];
    let after = &function[find_outside(function, '(')? + 1..];
    let given = after[find_outside(after, ')')? + 1..].trim_start().strip_prefix("->")?;
    let given = &given[..find_outside(given, '{').or_else(|| find_outside(given, ';')).unwrap_or(given.len())];
    let given = given.split(" where ").next().unwrap_or(given);
    let ty = type_name(given);
    let last = ty.rsplit('<').next()?;
    (ty.contains('(') || last.len() > 1 && last.starts_with(|c: char| c.is_ascii_uppercase())).then_some(ty)
}

/// What `step()` or `[]` gives on a cell, a list or an iterator (`type_name`).
pub(crate) fn step(ty: &str, step: &str) -> Option<String> {
    if ty.starts_with('(') {
        return step.parse().ok().and_then(|at| part(ty, at)).or_else(|| matches!(step, "clone" | "unwrap" | "expect").then(|| ty.to_string()));
    }
    let (outer, held) = ty.split_once('<')?;
    let same = matches!(step, "clone" | "unwrap" | "expect" | "as_ref" | "as_mut" | "ok" | "unwrap_or_default" | "to_owned" | "map_err" | "context");
    if same {
        return Some(ty.to_string());
    }
    let is_held = if is_cell(outer) {
        matches!(
            step,
            "borrow" | "borrow_mut" | "try_borrow" | "try_borrow_mut" | "lock" | "try_lock" | "read" | "write" | "get" | "get_mut"
                | "get_or_init" | "get_or_try_init" | "try_borrow_with" | "into_inner" | "upgrade" | "take"
        )
    } else if outer == "Iterator" {
        matches!(step, "next" | "next_back" | "last" | "nth" | "find" | "peek" | "max_by_key" | "min_by_key" | "max_by" | "min_by" | "max" | "min" | "next_if")
    } else {
        matches!(
            step,
            "[]" | "first" | "last" | "first_mut" | "last_mut" | "get" | "get_mut" | "pop" | "pop_front" | "pop_back" | "front" | "back"
                | "front_mut" | "back_mut" | "remove" | "swap_remove" | "peek"
        )
    };
    if is_map(outer) {
        let value = || part(held, 1);
        return match step {
            "[]" | "get" | "get_mut" | "remove" => value(),
            "iter" | "iter_mut" | "into_iter" | "drain" => Some(format!("Iterator<{held}")),
            "values" | "values_mut" | "into_values" => value().map(|value| format!("Iterator<{value}")),
            "keys" | "into_keys" => part(held, 0).map(|key| format!("Iterator<{key}")),
            _ => None,
        };
    }
    if is_held {
        return Some(held.to_string());
    }
    if outer == "Iterator" && step == "enumerate" {
        return (!held.contains('(')).then(|| format!("Iterator<(usize,{held}"));
    }
    let is_walk = if outer == "Iterator" {
        matches!(
            step,
            "iter" | "into_iter" | "by_ref" | "rev" | "filter" | "skip" | "take" | "skip_while" | "take_while" | "step_by" | "chain" | "cloned"
                | "copied" | "peekable" | "inspect" | "fuse" | "cycle"
        )
    } else {
        !is_cell(outer) && matches!(step, "iter" | "iter_mut" | "into_iter" | "drain")
    };
    if is_walk {
        return Some(format!("Iterator<{held}"));
    }
    (is_list(outer) && matches!(step, "as_slice" | "as_mut_slice" | "to_vec" | "split_off")).then(|| ty.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_type_parameter_is_the_first_of_its_traits_that_the_repo_has() {
        for (bounds, bound) in [
            (&[][..], "S+"),
            (&["Send", "std::fmt::Debug", "'static"], "S+"),
            (&["io::Read", "Clone", "crate::Sink"], "S+Read+Sink+"),
            (&["AsRef<Path>"], "Path"),
            (&["Into<Vec<Unit>>", "Sink"], "Vec<Unit"),
            (&["IntoIterator<Item = G>"], "Iterator<G"),
            (&["Send", "FnMut(&str) -> Report"], "Report"),
            (&["Fn(&str)"], "S+"),
        ] {
            assert_eq!(bound_type("S", bounds.iter().copied()), bound, "{bounds:?}");
        }
        let is_trait = |name: &str| name == "Sink" || name == "Source";
        for (ty, opened) in [
            ("S+Read+Sink+", "Sink"),
            ("S+Read+Sink+Source+", "Sink"),
            ("S+Read+", "S+"),
            ("S+", "S+"),
            ("Sink", "Sink"),
            ("Vec<S+Sink+", "Vec<Sink"),
            ("Map<K+Hash+,V+Source+", "Map<K+,Source"),
            ("S+Sink+@4-9;T+Source+@12-20", "Sink@4-9;Source@12-20"),
        ] {
            assert_eq!(open_bounds(ty, is_trait), opened, "{ty}");
        }
        let is_class = |name: &str| name == "TestResult";
        for (ty, opened) in [("CargoResult<Package", "Package"), ("CargoResult<Vec<Package", "Vec<Package"), ("TestResult<Package", "TestResult<Package"), ("Vec<IoResult<Package", "Vec<IoResult<Package"), ("Package", "Package")] {
            assert_eq!(open_result(ty, is_class), opened);
        }
    }

    #[test]
    fn a_type_is_named_by_what_a_call_on_it_reaches() {
        for (raw, name) in [
            ("&'a mut Shell", "Shell"),
            ("Option<Box<dyn Source + 'gctx>>", "Source"),
            ("RefCell<Option<Progress<'gctx>>>", "RefCell<Progress"),
            ("Arc<Mutex<Vec<core::Unit>>>", "Mutex<Vec<Unit"),
            ("&[Package]", "Vec<Package"),
            ("[u8; 4]", "Vec<u8"),
            ("HashMap<PackageId, Vec<Dep>>", "HashMap<(PackageId,Vec<Dep"),
            ("Option<(Project, Vec<Unit>)>", "(Project,Vec<Unit"),
            ("(Project, ())", "(Project,_"),
            ("CargoResult<&Package>", "CargoResult<Package"),
            ("io::Result<()>", ""),
            ("impl Iterator<Item = &'a Unit> + 'a", "Iterator<Unit"),
            ("cell::Ref<'_, Config>", "Config"),
            ("Ref<Config>", "Ref"),
            ("CounterWriter<W>", "CounterWriter"),
            ("((), ())", ""),
            ("(dyn Read + Send)", "Read"),
            ("Box<dyn Fn(&str) -> bool>", "bool"),
            ("&dyn Fn() -> CargoResult<&'a Fields>", "CargoResult<Fields"),
            ("impl FnMut(Unit)", "FnMut"),
            ("<T as Trait>::Out", ""),
        ] {
            assert_eq!(type_name(raw), name, "{raw}");
        }
    }

    #[test]
    fn a_signature_says_what_a_function_gives() {
        for (signature, ty) in [
            ("pub fn current(&self) -> CargoResult<&Package>", Some("CargoResult<Package")),
            ("pub(crate) fn find<F: Fn(&str) -> bool>(&self, f: F) -> Option<Shell> {", Some("Shell")),
            ("fn units(&self) -> impl Iterator<Item = &Unit> + '_", Some("Iterator<Unit")),
            ("fn get(&self) -> &T", None),
            ("fn len(&self) -> usize", None),
            ("fn run(&self)", None),
            ("fn get<T>(&self) -> Shell where T: Fn() -> Unit", Some("Shell")),
        ] {
            assert_eq!(returned_type(signature).as_deref(), ty, "{signature}");
        }
    }

    #[test]
    fn a_step_opens_a_cell_or_a_list() {
        assert_eq!(step("RefCell<Progress", "borrow_mut").as_deref(), Some("Progress"));
        assert_eq!(step("Mutex<Vec<Unit", "lock").as_deref(), Some("Vec<Unit"));
        assert_eq!(step("Vec<Unit", "iter").as_deref(), Some("Iterator<Unit"));
        assert_eq!(step("Iterator<Unit", "next").as_deref(), Some("Unit"));
        assert_eq!(step("Vec<Unit", "len"), None);
        assert_eq!(step("Iterator<Unit", "map"), None);
        assert_eq!(step("HashMap<(Id,Unit", "iter").as_deref(), Some("Iterator<(Id,Unit"));
        assert_eq!(step("HashMap<(Id,Unit", "get").as_deref(), Some("Unit"));
        assert_eq!(step("HashMap<(Id,Unit", "keys").as_deref(), Some("Iterator<Id"));
        assert_eq!(step("(Id,Vec<Unit", "1").as_deref(), Some("Vec<Unit"));
        assert_eq!(step("Iterator<Unit", "enumerate").as_deref(), Some("Iterator<(usize,Unit"));
        assert_eq!(step("Shell", "lock"), None);
    }
}
