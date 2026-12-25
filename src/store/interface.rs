//! Hash only data used to resolve graph edges. The first digest describes
//! what peers can see. The second includes file-local inputs and positions.
use super::*;
use std::collections::HashSet;

/// A Kotlin extension function's signature: `fun <T> Receiver<T>.name(...)`.
pub(crate) fn is_kotlin_extension(sig: &str) -> bool {
    kotlin_extension_type(sig).is_some()
}

/// The type that a Kotlin extension function extends: `Receiver<T>`.
fn kotlin_extension_type(sig: &str) -> Option<&str> {
    kotlin_function(sig)?.0
}

/// Of a Kotlin function: the type it extends, and the signature from its name on.
fn kotlin_function(sig: &str) -> Option<(Option<&str>, &str)> {
    let at = sig.match_indices("fun ").map(|(i, _)| i).find(|&i| i == 0 || sig.as_bytes()[i - 1] == b' ')?;
    let mut rest = sig[at + 4..].trim_start();
    if rest.starts_with('<') {
        let mut depth = 0i32;
        let mut end = None;
        for (i, c) in rest.char_indices() {
            match c {
                '<' => depth += 1,
                '>' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(i);
                        break;
                    }
                }
                _ => {}
            }
        }
        rest = rest[end? + 1..].trim_start();
    }
    let mut depth = 0i32;
    let mut name = 0;
    let mut before = ' ';
    for (i, c) in rest.char_indices() {
        match c {
            // `fun (() -> Unit).later()`
            '(' if i == 0 => depth += 1,
            '(' | ' ' | ':' | '=' if depth == 0 => break,
            '<' | '(' => depth += 1,
            '>' if before == '-' => {}
            '>' | ')' => depth -= 1,
            '.' if depth == 0 => name = i + 1,
            _ => {}
        }
        before = c;
    }
    Some(((name > 0).then(|| &rest[..name - 1]), &rest[name..]))
}

/// The signature of a Kotlin function from its name on.
pub(crate) fn kotlin_from_name(sig: &str) -> Option<&str> {
    Some(kotlin_function(sig)?.1)
}

/// The type that a Kotlin function declares: `Pipe` of `fun open(at: Int = now()): Pipe? = make(at)`. `None`
/// when `sig` is no Kotlin function, and an empty type when it declares none.
pub(crate) fn kotlin_declared_return(sig: &str) -> Option<&str> {
    let (_, from_name) = kotlin_function(sig)?;
    let mut depth = 0i32;
    let close = from_name.char_indices().find(|(_, c)| {
        depth += (*c == '(') as i32 - (*c == ')') as i32;
        *c == ')' && depth == 0
    });
    let declared = close.and_then(|(at, _)| from_name[at + 1..].trim_start().strip_prefix(':')).unwrap_or("");
    Some(declared.split(['=', '{']).next().unwrap_or("").trim().trim_end_matches('?'))
}

/// `static R Method(this T x, ..)` in C#.
pub(crate) fn is_csharp_extension(sig: &str) -> bool {
    sig.split_once('(').is_some_and(|(_, params)| params.trim_start().starts_with("this "))
}

/// Whether the language closes a declaration to every other file: `private` in Java, Kotlin,
/// TypeScript and C# (except in a partial class, see `is_partial_class`), and `private` or
/// `fileprivate` in Swift. Other languages have no such modifier, or let some other file through
/// (a PHP trait, a Rust submodule, a Ruby subclass).
pub(crate) fn closed_to_other_files(lang: Language, sig: &str) -> bool {
    if !matches!(
        lang,
        Language::Java | Language::Kotlin | Language::CSharp | Language::TypeScript | Language::Tsx | Language::Swift
    ) {
        return false;
    }
    // Modifiers stand before the declaring word: `class Url private constructor(..)` is open.
    // Swift `private(set) var` closes the setter only.
    let mut rest = sig;
    loop {
        rest = rest.trim_start();
        let end = rest.find(|c: char| c.is_whitespace() || matches!(c, '(' | '<' | '{')).unwrap_or(rest.len());
        let word = &rest[..end];
        rest = &rest[end..];
        if let Some(set) = rest.strip_prefix("(set)") {
            rest = set;
            continue;
        }
        match word {
            "private" => return true,
            "fileprivate" if lang == Language::Swift => return true,
            "" | "class" | "interface" | "enum" | "struct" | "record" | "object" | "fun" | "func" | "val" | "var"
            | "let" | "init" | "constructor" | "extension" | "protocol" => return false,
            _ if rest.starts_with(['(', '<', '{']) => return false,
            _ => {}
        }
    }
}

/// A C# `partial` class: its files share their private members.
pub(super) fn is_partial_class(lang: Language, kind: SymbolKind, sig: &str) -> bool {
    lang == Language::CSharp
        && matches!(kind, SymbolKind::Class | SymbolKind::Struct | SymbolKind::Interface)
        && sig.split_whitespace().any(|w| w == "partial")
}

/// How many type parameters a C# type or method declares: 1 for `Policy<TResult>` and `NoOp<T>()`.
pub(super) fn csharp_type_params(lang: Language, kind: SymbolKind, sig: &str, name: &str) -> u8 {
    if lang != Language::CSharp || name.is_empty() {
        return 0;
    }
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    for (at, _) in sig.match_indices(name) {
        let after = &sig[at + name.len()..];
        if sig[..at].ends_with(is_word) || after.starts_with(is_word) {
            continue;
        }
        let Some(list) = after.strip_prefix('<') else {
            // `Task<Outcome> Outcome<T>(..)`: the name stands before the brackets.
            if after.trim_start().starts_with(['(', ':', '{']) || after.trim().is_empty() {
                return 0;
            }
            continue;
        };
        let (mut depth, mut names, mut from) = (0, Vec::new(), 0);
        let end = list.char_indices().find_map(|(i, c)| {
            match c {
                '<' | '[' | '(' => depth += 1,
                '>' if depth == 0 => return Some(i),
                '>' | ']' | ')' => depth -= 1,
                ',' if depth == 0 => {
                    names.push(&list[from..i]);
                    from = i + 1;
                }
                _ => {}
            }
            None
        });
        names.push(&list[from..end.unwrap_or(list.len())]);
        let count = names.len().min(usize::from(super::NAMES_ITS_TYPES - 1)) as u8;
        let Some(end) = end else { return count };
        // `Outcome<T> Get()`: a type, not what is declared.
        let rest = list[end + 1..].trim_start();
        if rest.starts_with(is_word) && !rest.starts_with("where ") {
            continue;
        }
        let params = rest.strip_prefix('(').and_then(|rest| rest.get(..closing_bracket(rest)?));
        let is_shown = |param: &&str| {
            let param = param.trim_end().rsplit(|c| !is_word(c)).next().unwrap_or("");
            params.is_none_or(|params| params.split(|c| !is_word(c)).any(|word| word == param))
        };
        let is_method = matches!(kind, SymbolKind::Method | SymbolKind::Function);
        return if is_method && !names.iter().all(is_shown) { count | super::NAMES_ITS_TYPES } else { count };
    }
    0
}

/// Where the bracket ends that is open at the start of the text.
fn closing_bracket(text: &str) -> Option<usize> {
    let mut depth = 0;
    text.char_indices().find_map(|(i, c)| {
        match c {
            '(' => depth += 1,
            ')' if depth == 0 => return Some(i),
            ')' => depth -= 1,
            _ => {}
        }
        None
    })
}

/// `(int A, int B) Pair(int x)`: C# has the types of what a method returns in brackets too, and the
/// name after them. What is left starts at the name.
fn after_csharp_tuple(sig: &str) -> &str {
    let mut rest = sig;
    let (mut depth, mut angle) = (0, 0);
    for (i, c) in sig.char_indices() {
        match c {
            '<' if depth == 0 => angle += 1,
            '>' if depth == 0 && angle > 0 => angle -= 1,
            '(' if angle == 0 => depth += 1,
            ')' if depth > 0 => {
                depth -= 1;
                let after = sig[i + 1..].trim_start_matches(['?', '[', ']', ',', ' ']);
                if depth == 0 {
                    let is_name = after.starts_with(|c: char| c.is_alphabetic() || c == '_') && !after.starts_with("where ");
                    if !is_name {
                        break;
                    }
                    rest = after;
                }
            }
            _ => {}
        }
    }
    rest
}

/// The declared type of a Kotlin top-level property (`val ByteArrayPool: ObjectPool<ByteArray> = ..`).
pub(super) fn kotlin_val_type(sig: &str, name: &str) -> Option<String> {
    let at = [format!("val {name}:"), format!("var {name}:")]
        .iter()
        .find_map(|p| sig.find(p.as_str()).map(|i| i + p.len()))?;
    let rest = sig[at..].trim_start();
    let end = rest.find(['=', '{', '<', '?', ' ', '(']).unwrap_or(rest.len());
    let ty = rest[..end].rsplit('.').next()?;
    (ty.starts_with(|c: char| c.is_ascii_uppercase()) && ty.chars().all(|c| c.is_alphanumeric() || c == '_'))
        .then(|| ty.to_string())
}

/// The type that a C# method gives, with its type arguments: `Task<PluginInfo>` for
/// `public async Task<PluginInfo> Load()`. A type parameter of the method is `@` and its number, `Task<@0>`
/// for `Task<T> Get<T>()`, and `@this` when the method extends it: `static T Add<T>(this T builder)`.
/// None for built-in types.
pub(super) fn csharp_return_type(sig: &str, name: &str) -> Option<String> {
    let sig = sig.strip_prefix("@nested ").unwrap_or(sig);
    let pos = sig.match_indices(name).map(|(i, _)| i).find(|&i| {
        sig[..i].ends_with(' ') && sig[i + name.len()..].starts_with(['(', '<'])
    })?;
    let head = sig[..pos].trim_end();
    let mut depth = 0;
    let start = head.char_indices().rev().find(|(_, c)| {
        match c {
            '>' | ')' | ']' => depth += 1,
            '<' | '(' | '[' => depth -= 1,
            _ => {}
        }
        depth == 0 && *c == ' '
    });
    let ty = crate::parser::csharp_type_name(&head[start.map_or(0, |(at, _)| at + 1)..]);
    if !ty.starts_with(|c: char| c.is_ascii_uppercase()) {
        return None;
    }
    let after = &sig[pos + name.len()..];
    let Some((params, after)) = after.strip_prefix('<').and_then(|after| after.split_once('>')) else { return Some(ty) };
    let params: Vec<&str> = params.split(',').map(str::trim).collect();
    let mut first = after.trim_start_matches(['(', ' ', '\r', '\n', '\t']).split_whitespace();
    if params.contains(&ty.as_str()) && first.next() == Some("this") && first.next() == Some(ty.as_str()) {
        return Some("@this".to_string());
    }
    let mut out = String::with_capacity(ty.len());
    for part in ty.split_inclusive(|c: char| !(c.is_alphanumeric() || c == '_')) {
        let word = part.trim_end_matches(|c: char| !(c.is_alphanumeric() || c == '_'));
        match params.iter().position(|param| *param == word) {
            Some(at) => out.push_str(&format!("@{at}{}", &part[word.len()..])),
            None => out.push_str(part),
        }
    }
    Some(out)
}

/// A type without type arguments that is no type parameter.
pub(super) fn is_plain_type(ty: &str) -> bool {
    !ty.contains(['<', '@'])
}

/// The type that a Swift function gives, with the one that it stands in (`HTTPClient::Response`).
/// None for lists, tuples, basic types and the function's own type parameters.
pub(super) fn swift_return_type(sig: &str) -> Option<String> {
    let sig = sig.split_once("func ").map_or(sig, |(_, rest)| rest);
    let mut depth = 0i32;
    let mut start = None;
    let mut last = ' ';
    for (i, c) in sig.char_indices() {
        match c {
            '(' | '[' | '<' => depth += 1,
            '>' if last == '-' && depth == 0 => {
                start = Some(i + 1);
                break;
            }
            '>' if last == '-' => {}
            ')' | ']' | '>' => depth -= 1,
            '{' if depth == 0 => break,
            _ => {}
        }
        last = c;
    }
    let ty = sig[start?..].split('{').next().unwrap_or("").split(" where ").next().unwrap_or("").trim();
    if ty == "Self" {
        return Some(ty.to_string());
    }
    let name = crate::parser::swift_type_name(ty);
    let generics = sig.split('(').next().and_then(|head| head.split_once('<')).map_or("", |(_, generics)| generics);
    let is_parameter = generics.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|word| word == name);
    (name.starts_with(|c: char| c.is_ascii_uppercase()) && !is_parameter).then_some(name)
}

/// A Java method's declared return type, without type arguments (`ImmutableList<E> copyOf(..)`
/// returns `ImmutableList`). None for `void`, primitives and arrays.
pub(super) fn java_return_type(sig: &str, name: &str) -> Option<String> {
    let sig = sig.strip_prefix("@nested ").unwrap_or(sig);
    let pos = sig.match_indices(name).map(|(i, _)| i).find(|&i| {
        sig[..i].ends_with(' ') && sig[i + name.len()..].trim_start().starts_with('(')
    })?;
    let mut head = sig[..pos].trim_end();
    if head.ends_with('>') {
        let mut depth = 0i32;
        let mut open = None;
        for (i, c) in head.char_indices().rev() {
            match c {
                '>' => depth += 1,
                '<' => {
                    depth -= 1;
                    if depth == 0 {
                        open = Some(i);
                        break;
                    }
                }
                _ => {}
            }
        }
        head = head[..open?].trim_end();
    }
    let ret = head.rsplit(|c: char| c.is_whitespace() || c == '>').next()?;
    let ret = ret.rsplit('.').next().unwrap_or(ret);
    let ok = !ret.is_empty()
        && ret.chars().next().is_some_and(|c| c.is_ascii_uppercase())
        && ret.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    ok.then(|| ret.to_string())
}

/// The type parameter of a Java or Kotlin class that stands for the class itself: `B` of
/// `AbstractBuilder<T, B extends AbstractBuilder<T, B>>`. A method that returns it returns the
/// type it is called on.
pub(super) fn self_type_param<'s>(sig: &'s str, class: &str) -> Option<&'s str> {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let uses = |text: &'s str| {
        text.match_indices(class).map(|(i, _)| i).filter(move |&i| {
            !text[..i].ends_with(is_word) && text[i + class.len()..].starts_with('<')
        })
    };
    let params = &sig[uses(sig).next()? + class.len() + 1..];
    let param = uses(params).find_map(|i| {
        let head = params[..i].trim_end();
        let head = head.strip_suffix("extends").or_else(|| head.strip_suffix(':'))?.trim_end();
        head.rsplit(|c: char| !is_word(c)).next().filter(|p| !p.is_empty())
    });
    param
}

#[test]
fn self_type_params() {
    let java = "public abstract class Base<T, B extends Base<T, B>> extends Other<T, B>";
    assert_eq!(self_type_param(java, "Base"), Some("B"));
    assert_eq!(self_type_param("interface Conf<out T : Conf<T, O>, O : Opt>", "Conf"), Some("T"));
    assert_eq!(self_type_param("class Box<T extends List<T>>", "Box"), None);
    assert_eq!(self_type_param("static class Builder<T> extends Outer.Builder<T>", "Builder"), None);
}

pub(super) fn php_return_type(sig: &str, doc: &str) -> Option<String> {
    let explicit = sig.rsplit_once(')').and_then(|(_, tail)| tail.trim().strip_prefix(':'));
    let raw = explicit.or_else(|| doc.split_once("@return").map(|(_, tail)| tail))?;
    let ty = raw.split_whitespace().next()?.trim_start_matches('?')
        .split('|').next()?.trim_start_matches('\\');
    (ty.rsplit('\\').next()?.starts_with(char::is_uppercase)
        && ty.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '\\')))
        .then(|| ty.to_owned())
}

pub(super) fn signature_inputs(kind: SymbolKind, sig: &str) -> (u16, Option<String>) {
    let mut flags = 0u16;
    if sig.starts_with("@type_checking ") {
        flags |= SYM_FLAG_TYPE_CHECKING;
    }
    if sig.starts_with("@property ") {
        flags |= SYM_FLAG_PROPERTY;
    }
    if sig.starts_with("@setter ") {
        flags |= SYM_FLAG_SETTER;
    }
    if sig.starts_with("@nested ") {
        flags |= SYM_FLAG_NESTED_LOCAL;
    } else if sig.starts_with("@escaping ") {
        flags |= SYM_FLAG_NESTED_LOCAL | SYM_FLAG_ESCAPING;
    }
    if kind != SymbolKind::Method && sig.contains("export default") {
        flags |= SYM_FLAG_EXPORT_DEFAULT;
    }
    if sig.trim_start().starts_with("pub(") {
        flags |= SYM_FLAG_PUB_VIS;
    }
    if sig.starts_with("declare ") {
        flags |= SYM_FLAG_AMBIENT;
    }
    if sig.starts_with("expect ") || sig.contains(" expect ") {
        flags |= SYM_FLAG_KT_EXPECT;
    }
    if sig.starts_with("actual ") || sig.contains(" actual ") {
        flags |= SYM_FLAG_KT_ACTUAL;
    }
    // `override suspend fun close(cause: Throwable?)`: the word `fun` is only Kotlin's.
    if let Some((before, _)) = sig.split_once("fun ") {
        if before.split_whitespace().any(|word| word == "override") {
            flags |= SYM_FLAG_KT_OVERRIDE;
        }
    }
    let extends = matches!(kind, SymbolKind::Function | SymbolKind::Method).then(|| kotlin_extension_type(sig)).flatten();
    if let Some(ty) = extends {
        flags |= SYM_FLAG_KT_EXT;
        if crate::parser::clean_kotlin_swift_type_name(ty).is_empty() {
            flags |= SYM_FLAG_KT_EXT_BUILTIN;
        }
    }
    if kind == SymbolKind::Method
        && sig.split('(').next().is_some_and(|head| head.split_whitespace().any(|w| w == "static"))
    {
        flags |= SYM_FLAG_STATIC;
    }
    if matches!(kind, SymbolKind::Function | SymbolKind::Method) {
        if extends.is_none() && crate::resolver::rust_sig_has_self_param(sig) {
            flags |= SYM_FLAG_RUST_SELF_PARAM;
        }
        if (flags & SYM_FLAG_NESTED_LOCAL) == 0 {
            if let Some(rty) = crate::resolver::extract_signature_return_type(sig) {
                return (flags, Some(rty));
            }
        }
    }

    (flags, None)
}

/// The signature with every text and character in it replaced by `_`.
fn without_literals(sig: &str) -> std::borrow::Cow<'_, str> {
    if !sig.contains(['"', '\'']) {
        return sig.into();
    }
    let mut out = String::with_capacity(sig.len());
    let mut rest = sig;
    while let Some(at) = rest.find(['"', '\'']) {
        let quote = rest.as_bytes()[at];
        // `1'000'000` in C++
        let in_number = quote == b'\'' && at > 0 && rest.as_bytes()[at - 1].is_ascii_hexdigit();
        let mut escaped = false;
        let end = rest.bytes().enumerate().skip(at + 1).find(|&(_, b)| {
            let ends = b == quote && !escaped;
            escaped = b == b'\\' && !escaped;
            ends
        });
        let Some((end, _)) = end.filter(|_| !in_number) else {
            out.push_str(&rest[..=at]);
            rest = &rest[at + 1..];
            continue;
        };
        out.push_str(&rest[..at]);
        out.push('_');
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out.into()
}

/// Extract `(min_params, max_params)` from a Java/C#/C/C++ callable signature when the parameter
/// list `(...)` is complete (not truncated). Varargs (`...`, `params `) yield `max = u8::MAX`.
pub(crate) fn parse_param_arity(lang: Language, kind: SymbolKind, sig: &str) -> Option<(u8, u8)> {
    if !matches!(kind, SymbolKind::Function | SymbolKind::Method) {
        return None;
    }
    // `context(user: User) fun (() -> Unit).later(at: Int)` has the parameters after its name.
    let sig = match lang {
        Language::Kotlin => kotlin_function(sig).map_or(sig, |(_, from_name)| from_name),
        Language::CSharp => after_csharp_tuple(sig),
        Language::Cpp => after_cpp_operator(sig),
        _ => sig,
    };
    count_params(sig)
}

/// `(int a)` of `bool operator()(int a)` and of `bool operator<(int a)`, whose names have brackets.
fn after_cpp_operator(sig: &str) -> &str {
    let Some((_, sign)) = sig.split_once("operator") else { return sig };
    let sign = sign.trim_start();
    let params = sign.strip_prefix("()").unwrap_or(sign);
    match params.find('(') {
        Some(open) if sign.starts_with(|c: char| c.is_ascii_punctuation() && c != '_' && c != '"') => &params[open..],
        _ => sig,
    }
}

/// The same of the constructor in the header of a Kotlin class, and `SYM_FLAG_KT_PRIVATE_CONSTRUCTOR`
/// when it is private. A class without one takes no arguments.
pub(super) fn kotlin_constructor(lang: Language, kind: SymbolKind, sig: &str) -> Option<(u8, u8, u16)> {
    if lang != Language::Kotlin || kind != SymbolKind::Class {
        return None;
    }
    let at = sig.match_indices("class ").map(|(i, _)| i).find(|&i| i == 0 || sig.as_bytes()[i - 1] == b' ')?;
    let name = sig[at + 6..].trim_start();
    let after = name.trim_start_matches(|c: char| c.is_alphanumeric() || matches!(c, '_' | '`'));
    let mut depth = 0i32;
    let types = after.find(|c| {
        depth += (c == '<') as i32 - (c == '>') as i32;
        depth == 0 && !matches!(c, '>' | ' ')
    });
    let rest = types.map_or("", |i| &after[i..]);
    // `class Url internal constructor(..) : Base(..)`, `class Url(..)`, `class Url : Base(..)`.
    let header = match rest.find("constructor(").or_else(|| rest.find("constructor (")) {
        Some(i) if !rest[..i].contains([':', '{']) || rest.starts_with('@') => Some((&rest[..i], &rest[i..])),
        _ => rest.starts_with('(').then_some(("", rest)),
    };
    match header {
        Some((before, params)) => {
            let (min, max) = count_params(params)?;
            let private = before.split_whitespace().any(|word| word == "private");
            Some((min, max, if private { SYM_FLAG_KT_PRIVATE_CONSTRUCTOR } else { 0 }))
        }
        None if sig.ends_with('…') && !rest.starts_with(':') => None,
        None => Some((0, 0, 0)),
    }
}

/// The parameters in the first brackets.
fn count_params(sig: &str) -> Option<(u8, u8)> {
    // `sep: Char = ','`: what a text or a character holds separates nothing.
    let sig = &*without_literals(sig);
    let bytes = sig.as_bytes();
    let mut angle = 0i32;
    let mut open = None;
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'<' => angle += 1,
            b'>' if angle > 0 => angle -= 1,
            b'(' if angle == 0 => {
                open = Some(i);
                break;
            }
            _ => {}
        }
    }
    let open = open?;
    let mut depth = 0i32;
    let mut close = None;
    for (i, &b) in bytes.iter().enumerate().skip(open) {
        match b {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    close = Some(i);
                    break;
                }
            }
            _ => {}
        }
    }
    let close = close?;
    let inner = sig[open + 1..close].trim();
    if inner.is_empty() || inner == "void" {
        return Some((0, 0));
    }

    let mut min_p = 0u8;
    let mut max_p = 0u8;
    let mut has_varargs = false;
    let mut start = 0usize;
    let ib = inner.as_bytes();
    let mut p_depth = 0i32;
    let mut a_depth = 0i32;
    let mut b_depth = 0i32;
    let mut process_param = |raw_p: &str| {
        let p = raw_p.trim();
        if p.is_empty() {
            return;
        }
        if p == "..."
            || p.contains("...")
            || p.starts_with("params ")
            || p.contains(" params ")
            || p.starts_with("vararg ")
            || p.contains(" vararg ")
        {
            has_varargs = true;
            return;
        }
        // Top-level `=` indicates a default argument (C#/C++)
        let mut has_default = false;
        let mut d = 0i32;
        let mut prev = ' ';
        for ch in p.chars() {
            let arrow = ch == '>' && prev == '-';
            prev = ch;
            match ch {
                '>' if arrow => {}
                '(' | '[' | '<' | '{' => d += 1,
                ')' | ']' | '>' | '}' => d -= 1,
                '=' if d == 0 => {
                    has_default = true;
                    break;
                }
                _ => {}
            }
        }
        max_p = max_p.saturating_add(1).min(254);
        if !has_default {
            min_p = min_p.saturating_add(1).min(254);
        }
    };
    for (i, &c) in ib.iter().enumerate() {
        match c {
            b'(' => p_depth += 1,
            b')' => p_depth -= 1,
            b'<' => a_depth += 1,
            b'>' if a_depth > 0 && (i == 0 || ib[i - 1] != b'-') => a_depth -= 1,
            b'[' | b'{' => b_depth += 1,
            b']' | b'}' => b_depth -= 1,
            b',' if p_depth == 0 && a_depth == 0 && b_depth == 0 => {
                process_param(&inner[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    process_param(&inner[start..]);
    if has_varargs {
        max_p = u8::MAX;
    }
    Some((min_p, max_p))
}

// Shared by the parser-side digest and the resolver. Moving a function into
// a test helper changes visibility even if its qualified name stays the same.
pub(crate) fn nested_test_functions<'a>(
    language: Language,
    test: bool,
    items: impl Iterator<Item = (i64, SymbolKind, usize, usize, &'a str)>,
) -> HashSet<i64> {
    let mut nested = HashSet::new();
    if !test
        || !matches!(
            language,
            Language::TypeScript | Language::Tsx | Language::JavaScript
        )
    {
        return nested;
    }
    let mut fns: Vec<_> = items
        .filter(|(_, kind, ..)| matches!(kind, SymbolKind::Function | SymbolKind::Method))
        .collect();
    fns.sort_by_key(|s| (s.2, std::cmp::Reverse(s.3), s.4));
    let mut open: Vec<(usize, usize)> = Vec::new();
    for (id, kind, start, end, _) in fns {
        while open.last().is_some_and(|o| o.1 < start) {
            open.pop();
        }
        if kind == SymbolKind::Function && open.last().is_some_and(|o| o.0 < start && end <= o.1) {
            nested.insert(id);
        }
        open.push((start, end));
    }
    nested
}

#[derive(Clone, Debug)]
pub(crate) struct Fingerprints(pub(super) [u8; 64]);

// Create lazily on the first write (or after a test drops resolver_inputs). Absent fingerprints
// take the original dependency walk, including after an upgrade.
pub(super) fn writer<'a>(tx: &'a rusqlite::Transaction<'_>) -> Result<rusqlite::Statement<'a>> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS resolver_inputs (
        file_id INTEGER PRIMARY KEY REFERENCES files(id) ON DELETE CASCADE,
        hashes BLOB NOT NULL,
        first_sym_id INTEGER NOT NULL DEFAULT 0,
        blob BLOB NOT NULL DEFAULT X'')",
    )?;
    Ok(tx.prepare(
        "INSERT OR REPLACE INTO resolver_inputs(file_id, hashes, first_sym_id, blob) VALUES (?1,?2,?3,?4)",
    )?)
}

pub(super) fn matches(conn: &Connection, id: i64, inputs: &Fingerprints) -> Result<Option<bool>> {
    let mut stmt = conn.prepare_cached("SELECT hashes FROM resolver_inputs WHERE file_id=?1")?;
    let old: Option<Vec<u8>> = stmt.query_row([id], |row| row.get(0)).optional()?;
    Ok(old
        .filter(|old| old.len() == 64 && old[..32] == inputs.0[..32])
        .map(|old| old[32..] == inputs.0[32..]))
}

impl GraphStore {
    pub(crate) fn matching_inputs(
        &self,
        files: &[PreparedParsedFile],
    ) -> Result<HashMap<i64, bool>> {
        let mut matched = HashMap::new();
        if !self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='resolver_inputs')",
            [],
            |r| r.get::<_, bool>(0),
        )? {
            return Ok(matched);
        }
        let mut find = self
            .conn
            .prepare_cached("SELECT id FROM files WHERE path=?1")?;
        for file in files {
            if let Some(id) = find
                .query_row([&file.parsed.rel_path], |row| row.get(0))
                .optional()?
            {
                if let Some(local) = matches(&self.conn, id, &file.fingerprints)? {
                    matched.insert(id, local);
                }
            }
        }
        Ok(matched)
    }
}

// Matching interfaces guarantee identical declaration order. Pairing in that
// order preserves the occurrence number of repeated (qualified name, kind) keys.
pub(super) fn symbol_ids(tx: &Connection, id: i64, pf: &ParsedFile) -> Result<Vec<i64>> {
    let mut stmt = tx.prepare_cached(
        "SELECT id,qualified_name,kind FROM symbols WHERE file_id=?1 ORDER BY id",
    )?;
    let mut rows = stmt.query([id])?;
    let mut ids = Vec::with_capacity(pf.symbols.len());
    for symbol in &pf.symbols {
        let row = rows
            .next()?
            .context("missing symbol for stored interface")?;
        anyhow::ensure!(
            row.get_ref(1)?.as_str()? == symbol.qualified_name
                && row.get_ref(2)?.as_str()? == symbol.kind.as_str(),
            "stored interface does not match symbols"
        );
        ids.push(row.get(0)?);
    }
    anyhow::ensure!(rows.next()?.is_none(), "extra symbol for stored interface");
    Ok(ids)
}

pub(super) fn remap(tx: &Connection, old: i64, new: i64) -> Result<()> {
    for sql in [
        "UPDATE edges SET src_symbol_id=?2 WHERE src_symbol_id=?1",
        "UPDATE edges SET dst_symbol_id=?2 WHERE dst_symbol_id=?1",
        "UPDATE symbol_caller_stats SET symbol_id=?2 WHERE symbol_id=?1",
    ] {
        tx.prepare_cached(sql)?.execute([old, new])?;
    }
    tx.prepare_cached("DELETE FROM symbols WHERE id=?1")?
        .execute([old])?;
    Ok(())
}

#[cfg(test)]
mod closed_tests {
    use super::*;

    #[test]
    fn private_before_the_declaring_word_closes_it() {
        let closed = |l, s| closed_to_other_files(l, s);
        assert!(closed(Language::Java, "private static <T> void f(T t)"));
        assert!(closed(Language::Kotlin, "override private fun f()"));
        assert!(closed(Language::Kotlin, "private constructor(a: Int)"));
        assert!(closed(Language::Swift, "@nested fileprivate func f()"));
        assert!(closed(Language::Swift, "private(set) fileprivate var x: Int"));
        assert!(!closed(Language::Swift, "public private(set) var x: Int"));
        assert!(!closed(Language::Swift, "private(set) var x: Int"));
        assert!(!closed(Language::Kotlin, "class A private constructor(a: Int)"));
        assert!(!closed(Language::Java, "void privateThing(int x)"));
        assert!(!closed(Language::TypeScript, "constructor(private x: Foo)"));
        assert!(!closed(Language::Php, "private function f()"));
    }
}
