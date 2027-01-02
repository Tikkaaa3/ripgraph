//! Which calls without a link to a symbol may still reach it. `impact` answers `exact` when there
//! are none.
//!
//! The evidence is what the resolver found out about each call (`call_result`). This file adds only
//! what follows from the declaration of the symbol itself and the rules of its language. A rule on
//! the text of a call or its receiver belongs in the resolver, where it can also give a link.

use crate::c_macros::InMacro;
use crate::call_result::CallResult;
use crate::callblob::RawCall;
use crate::graph::is_owner_type_kind;
use crate::model::{FileRecord, Language, Symbol, SymbolKind};
use crate::resolver::rust_sig_has_self_param;
use crate::parser::is_rust_module_path;
use crate::store::interface::{closed_to_other_files, is_csharp_extension, is_kotlin_extension, parse_param_arity};
use crate::store::is_constructor_name;
use std::collections::HashSet;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Shape {
    /// A type, or a constructor: called by the name of the type.
    Type,
    /// Called on a value or a type.
    Member,
    /// Called by its name alone, or through its module.
    Function,
}

pub(crate) struct OpenCalls<'a> {
    target: &'a Symbol,
    file: &'a FileRecord,
    shape: Shape,
    /// The name of the type that declares the target.
    owner: Option<&'a str>,
    /// Values of types outside the repo have the member too: an extension of a library type, or
    /// the member of a protocol or trait.
    any_receiver: bool,
    /// No other file can name the target.
    own_file_only: bool,
    /// Declared without a receiver (`fn new(cx)`, `static int size(c)`): never called on a value.
    is_static: bool,
    /// Smallest and largest number of arguments.
    arity: Option<(u8, u8)>,
    /// Swift: the files of the target's module, and the ones that import it.
    module_files: &'a HashSet<i64>,
}

impl<'a> OpenCalls<'a> {
    /// `any_receiver`: see the function of that name.
    pub(crate) fn new(
        target: &'a Symbol,
        file: &'a FileRecord,
        any_receiver: bool,
        module_files: &'a HashSet<i64>,
    ) -> Self {
        let lang = file.language;
        let owner = target.qualified_name.rsplit("::").nth(1);
        let shape = match target.kind {
            SymbolKind::Class
            | SymbolKind::Struct
            | SymbolKind::Interface
            | SymbolKind::Trait
            | SymbolKind::Enum
            | SymbolKind::TypeAlias => Shape::Type,
            SymbolKind::Method if is_constructor_name(&target.name) || owner == Some(target.name.as_str()) => Shape::Type,
            SymbolKind::Method | SymbolKind::Property | SymbolKind::Field => Shape::Member,
            _ => Shape::Function,
        };
        let is_js = matches!(lang, Language::TypeScript | Language::Tsx | Language::JavaScript);
        let not_exported = is_js
            && file.is_module
            && !file.is_test
            && !target.exported
            && matches!(target.kind, SymbolKind::Function | SymbolKind::Constant | SymbolKind::Class)
            && owner.is_none()
            && !["@escaping ", "declare "].iter().any(|p| target.signature.starts_with(p))
            && !target.signature.contains("export default");
        let extension = match lang {
            Language::Kotlin => is_kotlin_extension(&target.signature),
            Language::CSharp => is_csharp_extension(&target.signature),
            _ => false,
        };
        let head = target.signature.split('(').next().unwrap_or("");
        let is_static = match lang {
            Language::Rust => {
                shape == Shape::Member && target.signature.contains("fn ") && !rust_sig_has_self_param(&target.signature)
            }
            Language::Java | Language::CSharp => {
                shape == Shape::Member && !extension && head.split_whitespace().any(|word| word == "static")
            }
            _ => false,
        };
        OpenCalls {
            target,
            file,
            shape,
            owner,
            is_static,
            any_receiver: any_receiver || extension,
            own_file_only: not_exported
                || target.signature.starts_with("@nested ")
                || (lang != Language::CSharp && closed_to_other_files(lang, &target.signature)),
            arity: matches!(lang, Language::Java | Language::CSharp | Language::Go)
                .then(|| parse_param_arity(lang, target.kind, &target.signature))
                .flatten(),
            module_files,
        }
    }

    pub(crate) fn callee_names(&self) -> Vec<&'a str> {
        callee_names(self.target, self.file.language)
    }

    /// Whether only the target's own file can call it.
    pub(crate) fn own_file_only(&self) -> bool {
        self.own_file_only
    }

    pub(crate) fn is_python_call(&self) -> bool {
        is_python_call(self.target, self.file.language)
    }

    /// Whether the call may run the `__call__` of an object. Its name is that of a variable, so
    /// only one that mentions the class counts (`self._highlighter(text)` for `Highlighter`).
    pub(crate) fn may_call_object(&self, call: &RawCall, from: &FileRecord) -> bool {
        let is_value = call.callee.starts_with(|c: char| c.is_ascii_lowercase() || c == '_');
        let owner = self.owner.unwrap_or("").to_ascii_lowercase();
        from.language == Language::Python
            && !matches!(
                call.result,
                CallResult::Linked | CallResult::Reference | CallResult::LocalValue | CallResult::Outside
            )
            && is_value
            && !call.receiver.as_deref().is_some_and(|r| r.starts_with("@prop"))
            && owner.len() >= 4
            && call.callee.to_ascii_lowercase().contains(&owner)
    }

    pub(crate) fn may_reach(&self, call: &RawCall, from: &FileRecord) -> bool {
        let receiver = call.receiver.as_deref().unwrap_or("").trim();
        // PHP: of these values only `$this` in a class with a base of a library, which can use the trait.
        let any_receiver = match self.file.language {
            Language::Php => self.any_receiver && call.result == CallResult::LibraryMember && matches!(receiver, "this" | "self" | "static"),
            _ => self.any_receiver,
        };
        match call.result {
            CallResult::Linked | CallResult::Reference | CallResult::LocalValue => return false,
            CallResult::Outside | CallResult::LibraryMember if !any_receiver => return false,
            CallResult::NoMember if !self.any_receiver && members_are_declared(from.language) => return false,
            CallResult::NotVisible if receiver.is_empty() && scope_is_known(from.language) && !self.is_handed_out() => return false,
            // On a value, and only a package holds functions.
            CallResult::OutsideGuess | CallResult::NoMember | CallResult::UnclearType | CallResult::MemberUnclear
                if self.file.language == Language::Go && self.shape == Shape::Function => return false,
            _ => {}
        }
        if !from.language.can_call(self.file.language) {
            return false;
        }
        let same_file = call.file_id == self.target.file_id;
        if !same_file && (self.own_file_only || !self.visible_in(from)) {
            return false;
        }
        if call.result == CallResult::InMacro {
            // No other file can call a `static` function of a `.c` or `.cpp` file.
            let is_source = self.file.path.rsplit_once('.').is_some_and(|(_, extension)| extension.starts_with('c'));
            let is_closed = self.shape == Shape::Function && !self.target.exported && is_source;
            let is_member = InMacro::of(receiver).is_some_and(|call| call.is_member);
            return (same_file || !is_closed) && (!is_member || self.shape == Shape::Member);
        }
        let is_in_target = same_file && (self.target.start_line..=self.target.end_line).contains(&call.line) && call.caller == self.target.qualified_name;
        if call.result == CallResult::LeftOut {
            // What tests declare can reach code that is none, and the tests of their folder.
            let is_near = !from.path.ends_with("_test.go") || folder(&from.path) == folder(&self.file.path);
            if !is_in_target && !(self.file.is_test && is_near) {
                return false;
            }
        } else if call.not_itself && is_in_target && (self.file.language != Language::Go || receiver.is_empty()) {
            // In Go, `r.inner.Close()` can close another object of the same type.
            return false;
        }
        // Swift `.init(..)` builds a type that the code does not name.
        if call.callee == "init" && self.shape == Shape::Type && from.language == Language::Swift {
            return receiver == "@implicit" && (same_file || self.module_files.contains(&call.file_id));
        }
        if self.target.signature.starts_with("@nested ") && !self.inside_scope_of_target(&call.caller) {
            return false;
        }
        self.fits(receiver, &call.callee, from.language) && self.takes(call.args)
    }

    /// A Python function in a function that returns it: `check = self.make_check()`, then `check()`.
    fn is_handed_out(&self) -> bool {
        self.file.language == Language::Python && self.target.signature.starts_with("@escaping ")
    }

    /// The parts of the visibility rules that need only the two paths.
    fn visible_in(&self, from: &FileRecord) -> bool {
        match self.file.language {
            // A name with a small letter stays in its package, which is one folder.
            Language::Go if self.target.name.starts_with(|c: char| c.is_lowercase() || c == '_') => {
                folder(&from.path) == folder(&self.file.path)
            }
            _ => true,
        }
    }

    /// A local function is called only in the function that holds it.
    fn inside_scope_of_target(&self, caller: &str) -> bool {
        let Some((scope, _)) = self.target.qualified_name.rsplit_once("::") else { return true };
        caller.strip_prefix(scope).is_some_and(|rest| rest.is_empty() || rest.starts_with("::"))
    }

    /// Whether a call written like this can be a call of something declared like the target.
    fn fits(&self, receiver: &str, callee: &str, lang: Language) -> bool {
        let builds = receiver == "@new" || receiver.starts_with("@new:") || receiver.starts_with(crate::parser::CPP_INIT);
        if receiver == "@implicit" {
            return self.shape == Shape::Type || callee == self.target.name;
        }
        match self.shape {
            Shape::Type => callee == self.target.name || builds || receiver.is_empty() || lang == Language::Swift,
            // A function named like a type (`Job()`) looks like a constructor call in Kotlin and Swift.
            _ if builds => matches!(lang, Language::Kotlin | Language::Swift),
            Shape::Member if self.is_static && is_value(receiver) => false,
            // `serde_json::from_str()` is a function of a module, never `Glob::from_str`.
            Shape::Member if lang == Language::Rust && is_rust_module_path(receiver) => false,
            Shape::Member => !receiver.is_empty() || !needs_receiver(lang),
            Shape::Function if receiver.is_empty() || self.owner.is_some() || self.any_receiver => true,
            Shape::Function => match lang {
                // A path has `::` (`paths::home`); anything else is a value.
                Language::Rust => receiver.contains("::"),
                // Only a package can hold a function, and its name is one plain word.
                Language::Go => {
                    receiver.starts_with(|c: char| c.is_lowercase() || c == '_')
                        && receiver.chars().all(|c| c.is_alphanumeric() || c == '_')
                }
                Language::C | Language::Php | Language::Ruby | Language::Java | Language::Kotlin | Language::CSharp => false,
                // A module name has a capital (`Basics.temp_await`).
                Language::Swift => receiver.starts_with(|c: char| c.is_uppercase()),
                _ => !["self", "this", "cls", "super"]
                    .iter()
                    .any(|own| receiver.strip_prefix(own).is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '(', '@']))),
            },
        }
    }

    fn takes(&self, args: Option<u8>) -> bool {
        match (self.arity, args) {
            (Some((min, max)), Some(n)) => (min..=max).contains(&n) || self.any_receiver,
            _ => true,
        }
    }
}

/// The names a call of `target` can have.
pub(crate) fn callee_names(target: &Symbol, lang: Language) -> Vec<&str> {
    let mut names = vec![target.name.as_str()];
    let is_type = matches!(target.kind, SymbolKind::Struct | SymbolKind::Class | SymbolKind::Enum);
    if target.kind == SymbolKind::Method && is_constructor_name(&target.name) {
        names.extend(target.qualified_name.rsplit("::").nth(1));
    } else if lang == Language::Swift && is_type {
        names.push("init");
    }
    names
}

pub(crate) fn is_python_call(target: &Symbol, lang: Language) -> bool {
    lang == Language::Python && target.name == "__call__"
}

/// Whether a value of any type may have the target as a member: it belongs to a Swift protocol or a
/// Rust or PHP trait, or extends a type the repo does not declare. `file_syms`: those of the target's file.
pub(crate) fn any_receiver<'a>(
    target: &Symbol,
    lang: Language,
    file_syms: impl Iterator<Item = &'a Symbol>,
    type_is_declared: impl FnOnce(&str) -> bool,
) -> bool {
    let Some((owner, _)) = target.qualified_name.rsplit_once("::") else { return false };
    if !matches!(lang, Language::Swift | Language::Rust | Language::Php) {
        return false;
    }
    let mut kinds = file_syms.filter(|s| s.qualified_name == owner && is_owner_type_kind(s.kind)).map(|s| s.kind).peekable();
    if lang == Language::Php {
        return kinds.any(|kind| kind == SymbolKind::Trait);
    }
    if kinds.peek().is_none() {
        return !type_is_declared(owner.rsplit("::").next().unwrap_or(owner));
    }
    kinds.any(|kind| matches!(kind, SymbolKind::Interface | SymbolKind::Trait))
}

/// A variable, field or call result, not the name of a type or module. `this` and `super` may stand
/// for the type of a static member.
fn is_value(receiver: &str) -> bool {
    let last = receiver.rsplit('.').next().unwrap_or(receiver).trim_start_matches(['&', '*', '(']);
    !receiver.contains("::")
        && !matches!(receiver, "this" | "super")
        && !receiver.starts_with('@')
        && last.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
}

/// Languages where the resolver sees everything a bare name can mean. Not in Kotlin and Ruby, where a
/// block can change the object that bare calls go to, nor in C++ (templates, macros, argument types)
/// and Swift (members of a protocol the type gets elsewhere).
fn scope_is_known(lang: Language) -> bool {
    !matches!(lang, Language::Kotlin | Language::Ruby | Language::Cpp | Language::Swift)
}

/// Languages where a type has only the members its declaration and bases show. Not the ones that find
/// a member at run time, nor C++ (a template parameter as a base), nor Go (a function in a field).
fn members_are_declared(lang: Language) -> bool {
    matches!(lang, Language::Rust | Language::Java | Language::Kotlin | Language::CSharp | Language::Swift)
}

/// Languages that call a member only through a receiver, also inside its own type.
fn needs_receiver(lang: Language) -> bool {
    matches!(
        lang,
        Language::Rust
            | Language::Go
            | Language::Python
            | Language::JavaScript
            | Language::TypeScript
            | Language::Tsx
            | Language::Php
    )
}

pub(crate) fn folder(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}
