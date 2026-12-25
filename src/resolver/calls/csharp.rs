//! C#: the type of a value, with its type arguments.

use super::members::Found;
use super::*;
use crate::graph::is_name_only_detail;
use crate::parser::{csharp_type_name, is_csharp_type_param, type_arg_count};

/// `Policy<` stands for both when one type is `Policy` and the other `Policy<T>`.
pub(crate) fn csharp_either<'t>(a: &'t str, b: &'t str) -> Option<&'t str> {
    let bare = |ty: &'t str| ty.split('<').next().unwrap_or(ty);
    if bare(a) != bare(b) {
        return None;
    }
    let long = if a.contains('<') { a } else { b };
    Some(&long[..=long.find('<')?])
}

/// How many type arguments the type has. `None` for `Policy<`, which leaves that open.
pub(super) fn csharp_known_args(ty: &str) -> Option<u8> {
    (!ty.ends_with('<')).then(|| type_arg_count(ty))
}

/// In front of a type that only the text of a call suggests: `GetService<Foo>()` of a library. Alone it is
/// what a call without links gives.
const MAYBE: char = '~';

/// The type, and whether it is certain.
pub(super) fn csharp_sure(ty: String) -> (String, TySource) {
    match ty.strip_prefix(MAYBE) {
        Some(ty) => (ty.to_string(), TySource::Guess),
        None => (ty, TySource::Hierarchy),
    }
}

/// `Dictionary<string,List<Foo>>`: `Dictionary` and the texts of its type arguments.
fn parts(ty: &str) -> (&str, Vec<&str>) {
    let Some((name, args)) = ty.split_once('<') else { return (ty, Vec::new()) };
    let Some(args) = args.strip_suffix('>') else { return (name, Vec::new()) };
    let (mut depth, mut from, mut out) = (0, 0, Vec::new());
    for (at, c) in args.char_indices() {
        match c {
            '<' | '(' | '[' => depth += 1,
            '>' | ')' | ']' => depth -= 1,
            ',' if depth == 0 => {
                out.push(&args[from..at]);
                from = at + 1;
            }
            _ => {}
        }
    }
    out.push(&args[from..]);
    (name, out)
}

impl<'a> Call<'_, 'a> {
    /// The type of a receiver that is what a call gives, or a value reached through its owner.
    pub(super) fn csharp_receiver_type(&self, recv: &str, barrel_cache: &mut BarrelCache) -> Option<(String, TySource)> {
        if self.file.src_file.language != Language::CSharp {
            return None;
        }
        let ty = if let Some(value) = self.csharp_value {
            self.csharp_bound_type(value, barrel_cache)
        } else if self.recv_is_call {
            let arg = self.call_labels.as_deref().and_then(|l| l.strip_prefix(crate::parser::CSHARP_TYPE_ARGS)?.split_once(':'));
            self.made_receiver.and_then(|made| self.csharp_made(made, arg.map(|(_, arg)| arg), barrel_cache))
        } else if recv.contains('.') && !recv.contains("()") {
            self.csharp_path_type(self.line, recv, barrel_cache)
        } else {
            None
        };
        ty.map(csharp_sure)
    }

    /// What call number `number` gives, which names the type `arg`. `services.GetService<Foo>()`: a method
    /// from outside the repo that names one type often gives that.
    fn csharp_made(&self, number: usize, arg: Option<&str>, barrel_cache: &mut BarrelCache) -> Option<String> {
        let ty = self.type_of_call(number, barrel_cache)?;
        let ty = if ty.starts_with(MAYBE) { format!("{MAYBE}{}", csharp_type_name(arg?)) } else { ty.replace("@0", arg.unwrap_or("@0")) };
        (ty.len() > 1 && !self.is_open(ty.trim_start_matches(MAYBE))).then_some(ty)
    }

    /// The type of a variable from what the parser says about it (`csharp_value`).
    pub(super) fn csharp_bound_type(&self, bound: &str, barrel_cache: &mut BarrelCache) -> Option<String> {
        let Some(from) = bound.strip_prefix('@') else { return Some(bound.to_string()) };
        let waiting = &self.file.waiting;
        if waiting.get() > 12 {
            self.file.is_cut.set(true);
            return None;
        }
        waiting.set(waiting.get() + 1);
        let ty = self.csharp_value_type(from, barrel_cache);
        waiting.set(waiting.get() - 1);
        ty.filter(|ty| !self.is_open(ty))
    }

    fn csharp_value_type(&self, from: &str, barrel_cache: &mut BarrelCache) -> Option<String> {
        let (mark, rest) = from.split_once(':')?;
        match mark {
            "made" => {
                let (line, callee) = rest.split_once(':')?;
                let (name, args) = parts(callee);
                let arg = if let [arg] = args.as_slice() { Some(*arg) } else { None };
                let calls = self.file.calls_on_line(line.parse().ok()?, name);
                // `var a = x.Make(); var b = y.Make();`: the type is known if both give the same.
                let mut types = calls.into_iter().map(|number| self.csharp_made(number, arg, barrel_cache));
                let ty = types.next().flatten()?;
                if !types.all(|other| other.as_ref() == Some(&ty)) {
                    return None;
                }
                Some(args.iter().enumerate().fold(ty, |ty, (at, arg)| ty.replace(&format!("@{at}"), arg)))
            }
            "of" => {
                let (line, path) = rest.split_once(':')?;
                self.csharp_path_type(line.parse().ok()?, path, barrel_cache)
            }
            _ => {
                let (name, of) = if mark == "get" { rest.split_once(':')? } else { ("", rest) };
                let of = self.csharp_bound_type(of, barrel_cache)?;
                let sure = of.trim_start_matches(MAYBE);
                let ty = match (mark, parts(sure)) {
                    ("await", ("Task" | "ValueTask", args)) => args.first().map(|ty| csharp_type_name(ty)).filter(|ty| !ty.is_empty()),
                    // `await client.GetAsync<Foo>()`
                    ("await", _) => (sure != of).then(|| sure.to_string()),
                    ("each" | "at", _) => self.csharp_element(sure, mark == "at"),
                    ("get", _) => self.csharp_property(sure, name),
                    _ => None,
                }?;
                Some(if sure == of { ty } else { format!("{MAYBE}{ty}") })
            }
        }
    }

    /// What a list of the library holds. A `Dictionary<K,V>` gives pairs, and `V` for a key.
    fn csharp_element(&self, list: &str, by_key: bool) -> Option<String> {
        let (name, args) = parts(list);
        if self.file.repo.known_class_names.contains(name) {
            return None;
        }
        let element = match args.as_slice() {
            [element] => csharp_type_name(element),
            [_, value] if by_key && name.ends_with("Dictionary") => csharp_type_name(value),
            [key, value] if name.ends_with("Dictionary") => format!("KeyValuePair<{key},{value}>"),
            _ => return None,
        };
        (!element.is_empty()).then_some(element)
    }

    /// The type of the property or field `name` of a value of type `of`.
    fn csharp_property(&self, of: &str, name: &str) -> Option<String> {
        let repo = self.file.repo;
        let (class, args) = parts(of);
        let held = match (class, name, args.as_slice()) {
            ("KeyValuePair", "Key", [key, _]) => Some(key),
            ("KeyValuePair", "Value", [_, value]) => Some(value),
            ("Task" | "ValueTask", "Result", [value]) | ("Lazy", "Value", [value]) => Some(value),
            _ => None,
        };
        if let Some(held) = held.filter(|_| !repo.known_class_names.contains(class)) {
            return Some(csharp_type_name(held)).filter(|ty| !ty.is_empty());
        }
        if repo.field_owner_conflicts.contains(&(class, name)) {
            return None;
        }
        let known = self.file.recv_types.field(Some(class), name).filter(|(_, src)| *src == TySource::Hierarchy);
        known.map(|(ty, _)| ty.to_string())
    }

    /// The type of `options.Retry.Policy` on a line: from the variable, the field or the class that it
    /// starts with, property by property.
    fn csharp_path_type(&self, line: usize, path: &str, barrel_cache: &mut BarrelCache) -> Option<String> {
        let mut names = path.split('.');
        let first = names.next()?;
        let owner = self.owner_caller.rsplit_once_cc().map(|(owner, _)| owner);
        let field = |name: &str| {
            let known = self.file.recv_types.field(owner, name).filter(|(_, src)| *src == TySource::Hierarchy);
            known.map(|(ty, _)| ty.to_string())
        };
        let mut maybe = String::new();
        let mut ty = if first == "this" {
            match names.next() {
                Some(name) => field(name)?,
                None => owner?.rsplit_cc().next()?.to_string(),
            }
        } else if let Some(bound) = self.recv_bind_on(line, first) {
            let ty = self.csharp_bound_type(bound, barrel_cache)?;
            if ty.starts_with(MAYBE) {
                maybe = MAYBE.to_string();
            }
            ty.trim_start_matches(MAYBE).to_string()
        } else {
            let is_class = || self.file.repo.known_class_names.contains(first).then(|| format!("{first}<"));
            field(first).or_else(is_class)?
        };
        for name in names {
            ty = self.csharp_property(&ty, name)?;
        }
        (!self.is_open(&ty)).then(|| maybe + &ty)
    }

    /// `T`, `TResult`: a type parameter, which can stand for any type.
    fn is_open(&self, ty: &str) -> bool {
        ty.starts_with('@') || is_csharp_type_param(ty) && !self.file.repo.known_class_names.contains(ty)
    }

    /// What the call gives that was found to link to these methods. Nothing when the link comes from the
    /// name alone, or when the methods give different types.
    pub(super) fn csharp_result(&self, found: &Found<'a>) -> Option<String> {
        let repo = self.file.repo;
        if found.type_by_name {
            return None;
        }
        if found.resolved.is_empty() {
            return Some(MAYBE.to_string());
        }
        let mut all: Option<String> = None;
        for (dst, _, why) in &found.resolved {
            if is_name_only_detail(why) && *why != "overload_ambiguous" {
                return None;
            }
            let ty = match repo.csharp_returns.get(&dst.id)?.as_str() {
                "@this" => found.csharp_type.clone().filter(|_| !found.type_by_name)?,
                ty => ty.to_string(),
            };
            all = match all {
                Some(known) if known != ty => Some(csharp_either(&known, &ty)?.to_string()),
                _ => Some(ty),
            };
        }
        all
    }
}
