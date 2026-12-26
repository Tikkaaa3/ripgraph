//! Swift overload matching by argument labels.
//!
//! Swift overloads often share one name and owner (`emit(warning:)`, `emit(error:)`), so the
//! name alone cannot pick the callee. The parser records each call's argument labels and value
//! shapes (`ParsedCall::labels`); this module reads a callable's parameter list from its stored
//! signature and tells whether a call's arguments can bind to it.

/// Parameter has a default value.
const P_DEFAULT: u8 = 1;
/// Variadic parameter (`T...`).
const P_VARIADIC: u8 = 2;
/// Function-typed parameter (takes a closure).
const P_FUNC: u8 = 4;
/// Tuple-typed parameter (`(T, U)`).
const P_TUPLE: u8 = 8;
/// Array or dictionary typed parameter (`[T]`, `[K: V]`). With `P_TUPLE` too: a collection of
/// tuples (`[(T, U)]`).
const P_COLLECTION: u8 = 16;
/// String-typed parameter (`String`, `StaticString`, `StringLiteralType`, ...).
const P_STRING: u8 = 32;

/// Declared `async`.
pub const S_ASYNC: u8 = 1;
/// Declared `static` / `class` (a type member, callable as `.name(...)`).
pub const S_STATIC: u8 = 2;
/// The stored signature was cut before the parameter list ended: parameters after the last
/// complete one are unknown.
const S_TRUNCATED: u8 = 4;
/// Marked `@_disfavoredOverload`: Swift picks it only when no other overload fits.
pub const S_DISFAVORED: u8 = 8;

/// A Swift callable's parameter list in one allocation: items joined by `,`, each a flag
/// character (`'@' + P_*`) followed by the external label (`_` when unlabeled). When the last
/// closure-typed parameter has a parsable function type, its closure's parameter count and types
/// follow after `|`: `<count>:` then the types joined by `,` (empty where not a plain type), as
/// in `@_,D_|1:PackageGraphResult` for `(_ g: ModulesGraph, _ body: (PackageGraphResult) throws
/// -> Void)`.
pub struct SwiftSig {
    enc: Box<str>,
    pub bits: u8,
}

pub(crate) fn top_level_split(s: &str, sep: u8) -> Vec<&str> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0;
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'(' | b'[' | b'{' | b'<' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'>' if i > 0 && matches!(b[i - 1], b'-' | b'=') => {}
            b'>' => depth -= 1,
            b'"' => {
                // Skip string literals in default values.
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    if b[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            c if c == sep && depth == 0 => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    out.push(&s[start..]);
    out
}

fn param_flags(ty_and_default: &str) -> u8 {
    let mut flags = 0u8;
    let parts = top_level_split(ty_and_default, b'=');
    if parts.len() > 1 {
        flags |= P_DEFAULT;
    }
    let mut ty = parts[0].trim();
    // Attributes and modifiers before the type.
    loop {
        if let Some(rest) = ty.strip_prefix('@') {
            if rest.starts_with("autoclosure") {
                // Any expression binds to an autoclosure: no shape restriction.
                return flags;
            }
            let end = rest
                .find(|c: char| !(c.is_alphanumeric() || c == '_'))
                .unwrap_or(rest.len());
            let mut r = &rest[end..];
            if r.starts_with('(') {
                if let Some(close) = r.find(')') {
                    r = &r[close + 1..];
                }
            }
            ty = r.trim_start();
        } else if let Some(rest) = ty
            .strip_prefix("inout ")
            .or_else(|| ty.strip_prefix("borrowing "))
            .or_else(|| ty.strip_prefix("consuming "))
            .or_else(|| ty.strip_prefix("sending "))
            .or_else(|| ty.strip_prefix("isolated "))
        {
            ty = rest.trim_start();
        } else {
            break;
        }
    }
    if let Some(rest) = ty.strip_suffix("...") {
        flags |= P_VARIADIC;
        ty = rest.trim_end();
    }
    if ty.starts_with('[') {
        flags |= P_COLLECTION;
        if ty[1..].trim_start().starts_with('(') && !ty.contains("->") {
            flags |= P_TUPLE;
        }
    } else if ty.contains("->") {
        flags |= P_FUNC;
    } else if matches!(
        ty.trim_end_matches(['?', '!']),
        "String" | "StaticString" | "StringLiteralType" | "Substring" | "Character"
            | "some StringProtocol"
    ) {
        flags |= P_STRING;
    } else if ty.starts_with('(') {
        let inner = ty.trim_end_matches(['?', '!']).trim();
        if let Some(inner) = inner.strip_prefix('(').and_then(|r| r.strip_suffix(')')) {
            if top_level_split(inner, b',').len() >= 2 {
                flags |= P_TUPLE;
            }
        }
    }
    flags
}

/// Drops `//` and `/* */` comments outside string literals (a multi-line parameter list may
/// carry them, with `,` `:` or `(` inside).
fn strip_comments(s: &str) -> std::borrow::Cow<'_, str> {
    if !s.contains("//") && !s.contains("/*") {
        return std::borrow::Cow::Borrowed(s);
    }
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    let mut seg = 0;
    while i < b.len() {
        match b[i] {
            b'"' => {
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    if b[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
                i += 1;
            }
            b'/' if b.get(i + 1) == Some(&b'/') => {
                out.push_str(&s[seg..i]);
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
                seg = i;
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                out.push_str(&s[seg..i]);
                i += 2;
                while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(b.len());
                seg = i;
                out.push(' ');
            }
            _ => i += 1,
        }
    }
    out.push_str(&s[seg.min(s.len())..]);
    std::borrow::Cow::Owned(out)
}

/// Reads the parameter list of a Swift `func` / `init` signature as stored in the index
/// (attributes and modifiers first, possibly cut short).
pub fn parse(sig: &str) -> Option<SwiftSig> {
    let name_at = sig
        .find("func ")
        .map(|i| i + 5)
        .or_else(|| sig.find("init").map(|i| i + 4))?;
    parse_parts(&sig[..name_at], &sig[name_at..])
}

/// Reads a parameter list from the declaration text split at the name: `head` holds the
/// attributes and modifiers, `rest` starts right after the name (`<T>(a: Int) async -> T`).
pub fn parse_parts(head: &str, rest: &str) -> Option<SwiftSig> {
    let rest = strip_comments(rest);
    let sig: &str = &rest;
    let b = sig.as_bytes();
    // The parameter list opens at the first `(` outside generic brackets after the name.
    let mut angle = 0i32;
    let mut open = None;
    for (i, &c) in b.iter().enumerate() {
        match c {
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
    let mut i = open;
    while i < b.len() {
        match b[i] {
            b'"' => {
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    if b[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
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
        i += 1;
    }
    let mut bits = 0u8;
    let inner = match close {
        Some(c) => {
            let tail = &sig[c + 1..];
            let effects = tail.split("->").next().unwrap_or("");
            if effects.split_whitespace().any(|w| w == "async") {
                bits |= S_ASYNC;
            }
            &sig[open + 1..c]
        }
        None => {
            bits |= S_TRUNCATED;
            &sig[open + 1..]
        }
    };
    if head.split_whitespace().any(|w| w == "static" || w == "class") {
        bits |= S_STATIC;
    }
    if head.contains("@_disfavoredOverload") {
        bits |= S_DISFAVORED;
    }
    let mut enc = String::new();
    let mut closure_types: Option<String> = None;
    let items = top_level_split(inner, b',');
    let n = items.len();
    for (k, item) in items.into_iter().enumerate() {
        let item = item.trim();
        if item.is_empty() {
            continue;
        }
        if close.is_none() && k + 1 == n {
            // The cut-off last parameter.
            break;
        }
        let Some(colon) = item.find(':') else {
            return None;
        };
        let names: Vec<&str> = item[..colon].split_whitespace().collect();
        let label = match names.as_slice() {
            [one] => *one,
            [ext, _internal] => *ext,
            _ => return None,
        };
        let label = label.trim_matches('`');
        let flags = param_flags(&item[colon + 1..]);
        if flags & P_FUNC != 0 {
            closure_types = closure_param_types(&item[colon + 1..]);
        }
        if !enc.is_empty() {
            enc.push(',');
        }
        enc.push(char::from(b'@' + flags));
        enc.push_str(label);
    }
    if let Some(ct) = closure_types {
        enc.push('|');
        enc.push_str(&ct);
    }
    Some(SwiftSig { enc: enc.into_boxed_str(), bits })
}

/// The parameter count and types of a closure-typed parameter (`@escaping (A, [B]) async throws
/// -> C` -> `2:A,`): plain type names (`Module.A` -> `A`, generics dropped), empty for
/// collections, tuples and functions. `None` when the type is not a function type.
fn closure_param_types(ty_and_default: &str) -> Option<String> {
    let mut ty = top_level_split(ty_and_default, b'=')[0].trim();
    while let Some(rest) = ty.strip_prefix('@') {
        let end = rest.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(rest.len());
        ty = rest[end..].trim_start();
    }
    // An optional closure: `((A) -> Void)?`.
    if let Some(inner) = ty.strip_suffix('?').or_else(|| ty.strip_suffix('!')) {
        let inner = inner.trim();
        if let Some(i) = inner.strip_prefix('(').and_then(|r| r.strip_suffix(')')) {
            ty = i.trim();
        }
    }
    let rest = ty.strip_prefix('(')?;
    let mut depth = 1i32;
    let mut close = None;
    for (i, c) in rest.char_indices() {
        match c {
            '(' | '[' | '<' => depth += 1,
            ')' | ']' | '>' => {
                depth -= 1;
                if depth == 0 {
                    close = Some(i);
                    break;
                }
            }
            _ => {}
        }
    }
    let params = &rest[..close?];
    if !rest[close? + 1..].contains("->") {
        return None;
    }
    // A trailing comma (`(A, B,) -> C`) adds no parameter.
    let items: Vec<&str> =
        top_level_split(params, b',').into_iter().filter(|p| !p.trim().is_empty()).collect();
    let mut out = format!("{}:", items.len());
    for (k, p) in items.into_iter().enumerate() {
        if k > 0 {
            out.push(',');
        }
        // `_ name: T` / `name: T` inside a function type.
        let p = match top_level_split(p, b':').as_slice() {
            [_, t] => t.trim(),
            _ => p.trim(),
        };
        let p = p.strip_prefix("inout ").unwrap_or(p).trim();
        let p = p.trim_end_matches(['?', '!']);
        let p = p.split('<').next().unwrap_or(p).trim();
        let p = p.rsplit('.').next().unwrap_or(p);
        if !p.is_empty()
            && p.starts_with(|c: char| c.is_ascii_uppercase())
            && p.chars().all(|c| c.is_alphanumeric() || c == '_')
        {
            out.push_str(p);
        }
    }
    Some(out)
}

/// The type of parameter `i` of the closure a call's trailing closure binds to (see `SwiftSig`).
pub fn closure_param_type(sig: SigRef<'_>, i: usize) -> Option<&str> {
    let (_, info) = sig.enc.split_once('|')?;
    let (_, types) = info.split_once(':')?;
    types.split(',').nth(i).filter(|t| !t.is_empty())
}

/// How many parameters the closure of the last closure-typed parameter takes.
fn closure_arity(enc: &str) -> Option<usize> {
    enc.split_once('|')?.1.split_once(':')?.0.parse().ok()
}

/// A closure argument: `c`, or the count of its declared parameters (`0`..`9`).
fn is_closure_shape(shape: u8) -> bool {
    shape == b'c' || shape.is_ascii_digit()
}

/// A borrowed parameter list (see `SwiftSig`).
#[derive(Clone, Copy)]
pub struct SigRef<'a> {
    enc: &'a str,
    pub bits: u8,
}

impl<'a> SigRef<'a> {
    /// The external labels of the parameters (`_` when unlabeled).
    pub fn labels(&self) -> impl Iterator<Item = &'a str> + 'a {
        let list = self.enc.split('|').next().unwrap_or("");
        list.split(',').filter(|p| p.len() > 1).map(|p| &p[1..])
    }
}

/// Every Swift callable's parameter list for one resolver run: ids sorted for binary search,
/// lists in one string. A map of boxed strings would cost about twice the memory.
#[derive(Default)]
pub struct SwiftSigs {
    ids: Vec<i64>,
    /// `(start in arena, length, bits)` per id.
    meta: Vec<(u32, u16, u8)>,
    arena: String,
}

impl SwiftSigs {
    pub fn build(mut sigs: Vec<(i64, SwiftSig)>) -> SwiftSigs {
        sigs.sort_unstable_by_key(|(id, _)| *id);
        sigs.dedup_by_key(|(id, _)| *id);
        let mut out = SwiftSigs {
            ids: Vec::with_capacity(sigs.len()),
            meta: Vec::with_capacity(sigs.len()),
            arena: String::with_capacity(sigs.iter().map(|(_, s)| s.enc.len()).sum()),
        };
        for (id, sig) in sigs {
            let (Ok(start), Ok(len)) = (u32::try_from(out.arena.len()), u16::try_from(sig.enc.len()))
            else {
                continue;
            };
            out.arena.push_str(&sig.enc);
            out.ids.push(id);
            out.meta.push((start, len, sig.bits));
        }
        out
    }

    pub fn get(&self, id: &i64) -> Option<SigRef<'_>> {
        let i = self.ids.binary_search(id).ok()?;
        let (start, len, bits) = self.meta[i];
        let start = start as usize;
        Some(SigRef { enc: &self.arena[start..start + len as usize], bits })
    }

    pub fn contains_key(&self, id: &i64) -> bool {
        self.ids.binary_search(id).is_ok()
    }
}

/// An enum case's associated values as a parameter list: `(identity: Id, path: String = "")`
/// or `(Int, String)` (unlabeled). `None` input: a case without values.
pub fn parse_enum_case(data: Option<&str>) -> Option<SwiftSig> {
    let mut enc = String::new();
    if let Some(data) = data {
        let data = strip_comments(data);
        let inner = data.trim().strip_prefix('(')?.strip_suffix(')')?;
        for item in top_level_split(inner, b',') {
            let item = item.trim();
            if item.is_empty() {
                continue;
            }
            let parts = top_level_split(item, b':');
            let (label, ty) = match parts.as_slice() {
                [ty] => ("_", *ty),
                [label, ..] => {
                    let label = label.trim().trim_matches('`');
                    (label, &item[label.len().min(item.len())..])
                }
                [] => continue,
            };
            let ty = ty.trim_start().strip_prefix(':').unwrap_or(ty);
            if label.is_empty() || label.contains(char::is_whitespace) {
                return None;
            }
            if !enc.is_empty() {
                enc.push(',');
            }
            enc.push(char::from(b'@' + param_flags(ty)));
            enc.push_str(label);
        }
    }
    Some(SwiftSig { enc: enc.into_boxed_str(), bits: S_STATIC })
}

impl SwiftSig {
    #[cfg(test)]
    pub fn as_ref(&self) -> SigRef<'_> {
        SigRef { enc: &self.enc, bits: self.bits }
    }

    /// One string for the resolver blob: a flag character (`'@' + bits`), then the list.
    pub fn to_stored(&self) -> Box<str> {
        let mut s = String::with_capacity(self.enc.len() + 1);
        s.push(char::from(b'@' + self.bits));
        s.push_str(&self.enc);
        s.into_boxed_str()
    }

    pub fn from_stored(s: &str) -> Option<SwiftSig> {
        let bits = s.as_bytes().first()?.checked_sub(b'@')?;
        Some(SwiftSig { enc: s[1..].into(), bits })
    }
}

/// Whether an argument of shape `shape` (see `ParsedCall::labels`) can bind to a parameter.
///
/// A tuple parameter (or a collection of tuples) needs a tuple (or collection) literal: a
/// plain value of unknown type is taken to be no tuple. Swift values are rarely tuples, and a
/// same-named library function usually takes the call instead: `XCTAssertEqual(a, b)` is
/// XCTest's, not a repo helper taking `(T, U)` pairs. With `unknown_fits` such a value may be one.
fn shape_fits(flags: u8, shape: Option<u8>, labeled: bool, unknown_fits: bool) -> bool {
    // An unlabeled tuple parameter needs a tuple literal (an array literal for an array of
    // tuples): XCTest's `XCTAssertEqual(a, b)` is not a repo helper over tuples. A label is
    // evidence enough (`log(changes: changes)` for `changes: [(A, B)]`).
    if flags & P_TUPLE != 0 && !labeled {
        let want = if flags & P_COLLECTION != 0 { b'a' } else { b't' };
        return shape == Some(want) || unknown_fits && shape.is_none();
    }
    let Some(shape) = shape else {
        return true;
    };
    if flags & P_FUNC != 0 {
        return !matches!(shape, b'l' | b's' | b'a' | b'e' | b't');
    }
    if is_closure_shape(shape) && flags & P_STRING != 0 {
        return false;
    }
    if flags & P_COLLECTION != 0 {
        return matches!(shape, b'a' | b'e');
    }
    if flags & P_STRING != 0 {
        return !matches!(shape, b'a' | b'e' | b't');
    }
    true
}

/// Whether a call whose arguments are `call` (the `ParsedCall::labels` string) can bind to
/// `sig`, following Swift's in-order label matching: a defaulted or variadic parameter may be
/// skipped, every other one needs its argument, and an unlabeled trailing closure binds to the
/// next parameter that can take a closure.
#[cfg(test)]
pub fn fits(sig: &SwiftSig, call: &str) -> bool {
    fit_cost(sig.as_ref(), call).is_some()
}

/// Like `fits`, with how loosely the call binds when it does: one point per parameter left to
/// its default or an empty variadic, one for arguments bound to a variadic, and one per string
/// literal passed to a non-string parameter. Swift prefers the overload that needs fewer of both (`init()` over
/// `init(emptyFiles: String...)`, `f(_ a:)` over `f(_ a:, b: Int = 0)`).
pub fn fit_cost(sig: SigRef<'_>, call: &str) -> Option<u32> {
    bind(sig, call, false)
}

/// Whether the call could bind if its values of unknown type are tuples (see `shape_fits`).
pub fn may_fit(sig: SigRef<'_>, call: &str) -> bool {
    bind(sig, call, true).is_some()
}

fn bind(sig: SigRef<'_>, call: &str, unknown_fits: bool) -> Option<u32> {
    let call = call.strip_prefix('^').unwrap_or(call);
    let truncated = sig.bits & S_TRUNCATED != 0;
    let enc = sig.enc.split('|').next().unwrap_or("");
    let params: Vec<(u8, &str)> = if enc.is_empty() {
        Vec::new()
    } else {
        enc
            .split(',')
            .map(|p| (p.as_bytes()[0] - b'@', &p[1..]))
            .collect()
    };
    // The closure count stored in the signature belongs to the last closure-typed parameter.
    let last_func = params.iter().rposition(|&(f, _)| f & P_FUNC != 0);
    let arity = closure_arity(sig.enc);
    let mut i = 0usize;
    let mut cost = 0u32;
    let mut variadic_open = false;
    if !call.is_empty() {
        for arg in call.split(',') {
            let (label, shape) = match arg.split_once(':') {
                Some((l, s)) => (l, s.as_bytes().first().copied()),
                None => (arg, None),
            };
            if label == "_" && variadic_open {
                continue;
            }
            variadic_open = false;
            if label == "{" {
                loop {
                    let Some(&(flags, _)) = params.get(i) else {
                        return truncated.then_some(cost);
                    };
                    i += 1;
                    if flags & P_FUNC != 0
                        || flags & (P_DEFAULT | P_TUPLE | P_COLLECTION | P_VARIADIC | P_STRING) == 0
                    {
                        // `{ path, cleanup in .. }` takes two parameters: not `(AbsolutePath) -> R`.
                        if let (Some(k), Some(n), true) = (
                            shape.filter(u8::is_ascii_digit).map(|d| usize::from(d - b'0')),
                            arity,
                            last_func == Some(i - 1),
                        ) {
                            if k != n {
                                return None;
                            }
                        }
                        break;
                    }
                    cost += 1;
                }
                continue;
            }
            loop {
                let Some(&(flags, plabel)) = params.get(i) else {
                    return truncated.then_some(cost);
                };
                if plabel == label {
                    if !shape_fits(flags, shape, label != "_", unknown_fits) {
                        return None;
                    }
                    if shape == Some(b's') && flags & P_STRING == 0 {
                        cost += 1;
                    }
                    variadic_open = flags & P_VARIADIC != 0;
                    if variadic_open {
                        // Swift ranks a variadic parameter below a plain one
                        // (`appending(_ component: String)` over `appending(_ components: String...)`).
                        cost += 1;
                    }
                    i += 1;
                    break;
                }
                if flags & (P_DEFAULT | P_VARIADIC) != 0 {
                    cost += 1;
                    i += 1;
                    continue;
                }
                return None;
            }
        }
    }
    let rest = &params[i.min(params.len())..];
    rest.iter()
        .all(|&(flags, _)| flags & (P_DEFAULT | P_VARIADIC) != 0)
        .then_some(cost + rest.len() as u32)
}

/// `list.sorted()`, `text.split(separator: ",")`: a function that every list or text has. One of the
/// repo with that name takes another label, or holds for some elements only.
pub fn is_library_call(name: &str, call: Option<&str>) -> bool {
    let known = matches!(
        name,
        "append" | "allSatisfy" | "contains" | "compactMap" | "dropFirst" | "dropLast" | "enumerated" | "filter" | "first"
            | "firstIndex" | "flatMap" | "forEach" | "index" | "insert" | "joined" | "last" | "lastIndex" | "makeIterator"
            | "map" | "max" | "min" | "prefix" | "reduce" | "remove" | "removeAll" | "removeFirst" | "removeLast"
            | "reversed" | "sorted" | "split" | "suffix"
    );
    let is_known_label = |arg: &str| {
        matches!(
            arg.split(':').next().unwrap_or(""),
            "" | "_" | "{" | "after" | "at" | "before" | "by" | "contentsOf" | "into" | "keepingCapacity" | "maxSplits" | "of"
                | "offsetBy" | "omittingEmptySubsequences" | "separator" | "where" | "while" | "whereSeparator"
        )
    };
    known && call.is_none_or(|call| call.trim_start_matches('^').split(',').all(is_known_label))
}

/// Whether the call was written under `await`.
pub fn awaited(call: &str) -> bool {
    call.starts_with('^')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fit(sig: &str, call: &str) -> bool {
        fits(&parse(sig).expect("parse"), call)
    }

    #[test]
    fn closure_parameter_types_and_arity() {
        let sig = |s: &str| parse(s).expect("parse");
        let t = sig("public func PackageGraphTester(_ graph: ModulesGraph, _ result: (PackageGraphResult) throws -> Void) rethrows");
        assert_eq!(closure_param_type(t.as_ref(), 0), Some("PackageGraphResult"));
        let t = sig("func check(do body: @escaping (Basics.Graph, [Diagnostic], Int?,) async throws -> ()) async");
        assert_eq!(closure_param_type(t.as_ref(), 0), Some("Graph"));
        assert_eq!(closure_param_type(t.as_ref(), 1), None);
        assert_eq!(closure_param_type(t.as_ref(), 2), Some("Int"));
        // A trailing closure's declared parameter count picks the overload.
        let one = sig("func withTemp<R>(prefix: String = \"\", _ body: (String) throws -> R) rethrows -> R");
        let two = sig("func withTemp<R>(prefix: String = \"\", _ body: (String, @escaping (String) -> Void) throws -> R) rethrows -> R");
        assert!(fits(&one, "{:1") && !fits(&one, "{:2"));
        assert!(fits(&two, "{:2") && !fits(&two, "{:1"));
        assert!(fits(&one, "{:c") && fits(&two, "{:c"));
        // A closure never binds to a string parameter.
        assert!(!fits(&sig("func f(_ s: String)"), "_:1"));
    }

    #[test]
    fn labels_pick_the_overload() {
        let warn = "public func emit(warning message: String, metadata: ObservabilityMetadata? = .none)";
        let diag = "public func emit(_ diagnostic: Diagnostic)";
        assert!(fit(warn, "warning:l"));
        assert!(fit(warn, "warning,metadata"));
        assert!(!fit(warn, "_"));
        assert!(fit(diag, "_"));
        assert!(!fit(diag, "warning:l"));
        assert!(!fit(diag, ""));
    }

    #[test]
    fn defaults_variadics_and_trailing_closures() {
        let s = "func run(_ name: String, args: String..., env: [String: String] = [:], body: @escaping () -> Void)";
        assert!(fit(s, "_,args,_,_,body:c"));
        assert!(fit(s, "_,{:c"));
        assert!(fit(s, "_,env:a,{:c"));
        assert!(!fit(s, "_"));
        assert!(!fit(s, "_,env:l,{:c"));
        let lock = "func withLock<T>(_ body: () throws -> T) rethrows -> T";
        assert!(fit(lock, "{:c"));
        assert!(!fit(lock, ""));
    }

    #[test]
    fn tuple_parameters_need_tuples() {
        let s = "public func XCTAssertEqual<T:Equatable, U:Equatable> (_ lhs:(T,U), _ rhs:(T,U), file: StaticString = #file, line: UInt = #line)";
        assert!(!fit(s, "_,_:l"));
        assert!(!fit(s, "_,_:s"));
        assert!(fit(s, "_:t,_:t"));
        assert!(!fit(s, "_,_"));
        let pairs = "public func XCTAssertEqual<T: CustomStringConvertible>( _ assignment: [(container: T, version: Version)], _ expected: [T: Version], file: StaticString = #file, line: UInt = #line)";
        assert!(!fit(pairs, "_,_"));
        assert!(fit(pairs, "_:a,_:a"));
        assert!(fit(pairs, "_:a,_:e"));
        assert!(!fit(pairs, "_:e,_"));
        // Values of unknown type may still be tuples; literals are not.
        assert!(may_fit(parse(pairs).unwrap().as_ref(), "_,_"));
        assert!(!may_fit(parse(s).unwrap().as_ref(), "_,_:l"));
    }

    #[test]
    fn cost_prefers_the_most_specific_overload() {
        let cost = |sig: &str, call: &str| fit_cost(parse(sig).unwrap().as_ref(), call);
        assert_eq!(cost("public convenience init()", ""), Some(0));
        assert_eq!(cost("public convenience init(emptyFiles files: String...)", ""), Some(1));
        assert_eq!(cost("public init(_ value: StringLiteralType)", "_:s"), Some(0));
        assert_eq!(cost("public init(_ underlying: TSCAbsolutePath)", "_:s"), Some(1));
        assert_eq!(cost("func f(_ a: Int, b: Int = 0)", "_"), Some(1));
    }

    #[test]
    fn async_static_and_truncated() {
        let a = parse("public func fetch(id: Int) async throws -> Data").unwrap();
        assert!(a.bits & S_ASYNC != 0 && a.bits & S_STATIC == 0);
        let s = parse("public static func make(id: Int) -> Self").unwrap();
        assert!(s.bits & S_STATIC != 0);
        let t = "init( toolsBuildParameters: BuildParameters, destinationBuildParameters: BuildParameters, scratchDirectory: Ab";
        assert!(fit(t, "toolsBuildParameters,destinationBuildParameters,scratchDirectory,manifestPath"));
        assert!(!fit(t, "destinationBuildParameters"));
        assert!(fit("public init()", ""));
        assert!(!fit("public init()", "_"));
        let d = parse_parts("@_disfavoredOverload\n  public static func ", "fullMessage(for _error: Error) -> String")
            .unwrap();
        assert!(d.bits & S_DISFAVORED != 0 && d.bits & S_STATIC != 0);
    }

    #[test]
    fn labeled_tuple_params_take_any_value() {
        let log = "private func log(changes: [(PackageReference, Change)], store: Store)";
        assert!(fit(log, "changes,store"));
        let helper = "public func XCTAssertEqual<T>(_ a: [(container: T, version: Version)], _ e: [T: Version])";
        assert!(!fit(helper, "_,_"));
        assert!(fit(helper, "_:a,_:a"));
    }

    #[test]
    fn enum_cases() {
        let c = parse_enum_case(Some("(identity: Id, path: String = \"\", (Int, Int))")).unwrap();
        assert!(fits(&c, "identity,_:t"));
        assert!(!fits(&c, "identity"));
        assert!(fits(&c, "identity,path:s,_:t"));
        assert!(!fits(&c, "path"));
        let u = parse_enum_case(Some("(String)")).unwrap();
        assert!(fits(&u, "_:s") && !fits(&u, "name:s"));
        assert!(fits(&parse_enum_case(None).unwrap(), ""));
    }

    #[test]
    fn whole_declarations_with_comments() {
        let sig = parse_parts(
            "public static ",
            "<T>(\n    name: String, // the name, (or alias)\n    url: String = \"https://x/(y)\",\n    _ body: @escaping () -> T\n) async throws -> T",
        )
        .unwrap();
        assert!(sig.bits & S_STATIC != 0 && sig.bits & S_ASYNC != 0);
        assert!(fits(&sig, "name:s,{:c"));
        assert!(fits(&sig, "name,url:s,_:c"));
        let back = SwiftSig::from_stored(&sig.to_stored()).unwrap();
        assert_eq!(back.bits, sig.bits);
        assert!(fits(&back, "name,{:c"));
    }
}
