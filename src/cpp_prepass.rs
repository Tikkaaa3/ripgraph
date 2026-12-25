//! C/C++ header language detection and no-op macro blanking pre-pass (Q2.1 & Q2.2).
//!
//! 1. `.h` language detection by content (with repo-majority fallback) so C++ header-only
//!    libraries like `fmt` parse as C++ while C codebases like `htop` stay C with zero FPs.
//! 2. No-op attribute/specifier/namespace-brace macro blanking (preserving byte offsets and
//!    newlines) so macros like `FMT_CONSTEXPR`, `FMT_BEGIN_NAMESPACE`, and `ATTR_NONNULL(...)`
//!    never cause tree-sitter parse errors.

use crate::model::{FastMap, FastSet, Language};
use rayon::prelude::*;
use std::fs;
use std::path::{Path, PathBuf};

/// Pre-scanned C/C++ repository context shared across parallel file parses.
#[derive(Debug, Clone, Default)]
pub struct CppRepoContext {
    pub has_c_or_cpp: bool,
    pub repo_prefers_cpp: bool,
    pub noop_object_macros: FastSet<String>,
    pub noop_func_macros: FastSet<String>,
    /// Macros that stand for `try` or, with their argument, for `catch (..)`.
    pub try_macros: FastMap<String, &'static str>,
    pub fingerprint: String,
}

/// A larger file is generated code: its macros are not looked at.
pub const MAX_MACRO_FILE: u64 = 1_500_000;

#[inline]
pub fn is_c_or_cpp_ext(ext: &str) -> bool {
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx"
    )
}

/// Detect whether a `.h` header file should be parsed as C++ or C.
///
/// Strong C++ signals only (intentionally omits `nullptr`/`constexpr` which are valid C23):
/// - `namespace <ident>? {` or `namespace <ident>::`
/// - `template <` / `template<`
/// - `std::`
/// - `public:` / `private:` / `protected:`
/// - `class <ident> ... {` (or `class <ident> :`)
/// - `#include <header>` without a file extension (e.g. `<string>`, `<vector>`, `<cstdint>`)
pub fn detect_header_language(source: &str, repo_prefers_cpp: bool) -> Language {
    let b = source.as_bytes();
    let n = b.len();
    let mut i = 0usize;
    let mut at_line_start = true;

    while i < n {
        let c = b[i];
        // Skip comments
        if c == b'/' && i + 1 < n {
            if b[i + 1] == b'/' {
                i += 2;
                while i < n && b[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            if b[i + 1] == b'*' {
                i += 2;
                while i + 1 < n && !(b[i] == b'*' && b[i + 1] == b'/') {
                    if b[i] == b'\n' {
                        at_line_start = true;
                    }
                    i += 1;
                }
                i = (i + 2).min(n);
                continue;
            }
        }
        // Skip string / char literals
        if c == b'"' || c == b'\'' {
            let q = c;
            i += 1;
            while i < n {
                if b[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if b[i] == q {
                    i += 1;
                    break;
                }
                if b[i] == b'\n' {
                    at_line_start = true;
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if c == b'\n' {
            at_line_start = true;
            i += 1;
            continue;
        }
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }

        // Preprocessor `#include <...>` without extension (e.g. `#include <vector>`, `<cstdint>`)
        if at_line_start && c == b'#' {
            at_line_start = false;
            i += 1;
            while i < n && matches!(b[i], b' ' | b'\t') {
                i += 1;
            }
            if source[i..].starts_with("include") {
                let mut j = i + 7;
                while j < n && matches!(b[j], b' ' | b'\t') {
                    j += 1;
                }
                if j < n && b[j] == b'<' {
                    let start = j + 1;
                    let mut end = start;
                    while end < n && b[end] != b'>' && b[end] != b'\n' {
                        end += 1;
                    }
                    if end < n && b[end] == b'>' && end > start {
                        let inc = source[start..end].trim();
                        if !inc.is_empty()
                            && !inc.contains('.')
                            && !inc.contains('/')
                            && inc.bytes().all(|ch| ch.is_ascii_alphanumeric() || ch == b'_')
                        {
                            return Language::Cpp;
                        }
                    }
                }
            }
            // Skip rest of preprocessor line
            while i < n && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }

        if c.is_ascii_alphabetic() || c == b'_' {
            let was_line_start = at_line_start;
            at_line_start = false;
            let start = i;
            i += 1;
            while i < n && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            let word = &source[start..i];
            match word {
                "std" => {
                    if i + 1 < n && b[i] == b':' && b[i + 1] == b':' {
                        return Language::Cpp;
                    }
                }
                "template" => {
                    let mut j = i;
                    while j < n && b[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if j < n && b[j] == b'<' {
                        return Language::Cpp;
                    }
                }
                "namespace" => {
                    let mut j = i;
                    while j < n && b[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if j < n && b[j] == b'{' {
                        return Language::Cpp;
                    }
                    if j < n && (b[j].is_ascii_alphabetic() || b[j] == b'_') {
                        while j < n && (b[j].is_ascii_alphanumeric() || matches!(b[j], b'_' | b':')) {
                            j += 1;
                        }
                        while j < n && b[j].is_ascii_whitespace() {
                            j += 1;
                        }
                        if j < n && matches!(b[j], b'{' | b'=') {
                            return Language::Cpp;
                        }
                    }
                }
                "public" | "private" | "protected" if was_line_start => {
                    let mut j = i;
                    while j < n && matches!(b[j], b' ' | b'\t') {
                        j += 1;
                    }
                    if j < n && b[j] == b':' && (j + 1 >= n || b[j + 1] != b':') {
                        return Language::Cpp;
                    }
                }
                "class" if was_line_start => {
                    // `class Foo {` or `class Foo : public Bar {` or `class API Foo {`
                    let mut j = i;
                    let mut saw_ident = false;
                    let mut steps = 0usize;
                    while j < n && steps < 120 {
                        let ch = b[j];
                        if ch == b'{' || (saw_ident && ch == b':' && (j + 1 >= n || b[j + 1] != b':')) {
                            if saw_ident {
                                return Language::Cpp;
                            }
                            break;
                        }
                        if matches!(ch, b';' | b')' | b'=' | b',') {
                            break;
                        }
                        if ch.is_ascii_alphabetic() || ch == b'_' {
                            saw_ident = true;
                        }
                        j += 1;
                        steps += 1;
                    }
                }
                _ => {}
            }
            continue;
        }

        at_line_start = false;
        i += 1;
    }

    if repo_prefers_cpp {
        Language::Cpp
    } else {
        Language::C
    }
}

#[derive(Debug, Clone)]
struct MacroDef {
    is_func: bool,
    body: String,
}

fn is_noop_specifier_token(tok: &str) -> bool {
    matches!(
        tok,
        "inline"
            | "__inline"
            | "__inline__"
            | "__forceinline"
            | "static"
            | "extern"
            | "constexpr"
            | "consteval"
            | "constinit"
            | "const"
            | "volatile"
            | "mutable"
            | "virtual"
            | "explicit"
            | "friend"
            | "noexcept"
            | "override"
            | "final"
            | "register"
            | "restrict"
            | "__restrict"
            | "__restrict__"
            | "thread_local"
            | "export"
            | "__extension__"
            | "__cdecl"
            | "__stdcall"
            | "__fastcall"
            | "__thiscall"
            | "__vectorcall"
            | "__attribute__"
            | "__declspec"
            | "_Pragma"
            | "alignas"
            | "noreturn"
            | "_Noreturn"
            | "deprecated"
            | "nodiscard"
            | "maybe_unused"
            | "fallthrough"
            | "likely"
            | "unlikely"
    )
}

fn is_cpp_keyword_name(name: &str) -> bool {
    matches!(
        name,
        "alignas"
            | "alignof"
            | "auto"
            | "bool"
            | "break"
            | "case"
            | "catch"
            | "char"
            | "class"
            | "const"
            | "consteval"
            | "constexpr"
            | "constinit"
            | "continue"
            | "decltype"
            | "default"
            | "delete"
            | "do"
            | "double"
            | "else"
            | "enum"
            | "explicit"
            | "export"
            | "extern"
            | "false"
            | "final"
            | "float"
            | "for"
            | "friend"
            | "goto"
            | "if"
            | "inline"
            | "int"
            | "long"
            | "mutable"
            | "namespace"
            | "new"
            | "noexcept"
            | "nullptr"
            | "operator"
            | "override"
            | "private"
            | "protected"
            | "public"
            | "register"
            | "restrict"
            | "return"
            | "short"
            | "signed"
            | "sizeof"
            | "static"
            | "struct"
            | "switch"
            | "template"
            | "this"
            | "throw"
            | "true"
            | "try"
            | "typedef"
            | "typename"
            | "union"
            | "unsigned"
            | "using"
            | "virtual"
            | "void"
            | "volatile"
            | "while"
    )
}

fn strip_c_comments(raw: &str) -> String {
    let b = raw.as_bytes();
    let n = b.len();
    let mut out = String::with_capacity(n);
    let mut i = 0usize;
    let mut quote: Option<u8> = None;
    while i < n {
        let c = b[i];
        if let Some(q) = quote {
            // Copy whole characters: a byte pushed `as char` turns `é` into `Ã©`.
            let escape = usize::from(c == b'\\' && i + 1 < n);
            let len = raw[i + escape..].chars().next().map_or(1, char::len_utf8) + escape;
            out.push_str(&raw[i..i + len]);
            if c == q {
                quote = None;
            }
            i += len;
            continue;
        }
        if c == b'"' || c == b'\'' {
            quote = Some(c);
            out.push(c as char);
            i += 1;
            continue;
        }
        if c == b'/' && i + 1 < n && b[i + 1] == b'/' {
            while i < n && b[i] != b'\n' {
                i += 1;
            }
            out.push(' ');
            continue;
        }
        if c == b'/' && i + 1 < n && b[i + 1] == b'*' {
            i += 2;
            while i + 1 < n && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(n);
            out.push(' ');
            continue;
        }
        if let Some(ch) = raw[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

/// Returns true if a `#define` body holds ONLY empty/specifiers/attributes/pragmas/known-noop macros,
/// or is a namespace / `extern "C"` / export brace macro (`FMT_BEGIN_NAMESPACE`, `FMT_END_NAMESPACE`, etc.).
fn body_is_noop_macro(
    name: &str,
    body_raw: &str,
    known_obj: &FastSet<String>,
    known_fn: &FastSet<String>,
) -> bool {
    let clean = strip_c_comments(body_raw);
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        return true;
    }

    // Namespace / `extern "C"` / export brace wrapper macros (object-like):
    // e.g. `namespace fmt { inline namespace v10 {`, `extern "C" {`, `export {`, `}`, `}}`
    let name_up = name.to_ascii_uppercase();
    let looks_like_block_macro = name_up.contains("NAMESPACE")
        || name_up.contains("EXPORT")
        || name_up.contains("EXTERN_C")
        || name_up.contains("BEGIN_")
        || name_up.contains("END_");
    if looks_like_block_macro {
        if trimmed.chars().all(|c| c == '}' || c == ';' || c.is_ascii_whitespace()) {
            return true;
        }
        if trimmed.contains("namespace ") && trimmed.contains('{') {
            return true;
        }
        if trimmed.starts_with("extern \"C\"") && trimmed.contains('{') {
            return true;
        }
        if trimmed == "export {" || trimmed == "export{" {
            return true;
        }
    }

    // Parse body tokens: allow specifiers, `[[...]]`, `__attribute__((...))`, `__declspec(...)`,
    // `_Pragma(...)`, `noexcept(...)`, and calls/refs to already-known no-op macros.
    let b = trimmed.as_bytes();
    let n = b.len();
    let mut i = 0usize;
    while i < n {
        while i < n && b[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= n {
            break;
        }
        // `[[...]]` C++11 attribute
        if i + 1 < n && b[i] == b'[' && b[i + 1] == b'[' {
            let mut depth = 0i32;
            while i < n {
                if b[i] == b'[' {
                    depth += 1;
                } else if b[i] == b']' {
                    depth -= 1;
                    i += 1;
                    if depth <= 0 {
                        break;
                    }
                    continue;
                }
                i += 1;
            }
            continue;
        }
        if b[i].is_ascii_alphabetic() || b[i] == b'_' {
            let start = i;
            i += 1;
            while i < n && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            let tok = &trimmed[start..i];
            let allowed_paren = matches!(
                tok,
                "__attribute__" | "__declspec" | "_Pragma" | "noexcept" | "alignas" | "deprecated"
            ) || known_fn.contains(tok);
            let allowed_bare = is_noop_specifier_token(tok) || known_obj.contains(tok);
            let mut j = i;
            while j < n && b[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < n && b[j] == b'(' {
                if !allowed_paren {
                    return false;
                }
                let mut depth = 0i32;
                i = j;
                while i < n {
                    if b[i] == b'(' {
                        depth += 1;
                    } else if b[i] == b')' {
                        depth -= 1;
                        i += 1;
                        if depth <= 0 {
                            break;
                        }
                        continue;
                    }
                    i += 1;
                }
                continue;
            }
            if allowed_bare {
                continue;
            }
            return false;
        }
        return false;
    }
    true
}

/// The word that a macro stands for when one of its definitions is `try` or `catch (x)`. Without
/// exceptions it is something else: `#define FMT_CATCH(x) if (false)`.
fn try_or_catch(name: &str, variants: &[MacroDef]) -> Option<&'static str> {
    let is = |v: &MacroDef, word: &str, is_func: bool| {
        let body = strip_c_comments(&v.body);
        let rest = body.trim().strip_prefix(word).map(str::trim_start);
        v.is_func == is_func && rest.is_some_and(|rest| if is_func { rest.starts_with('(') } else { rest.is_empty() })
    };
    if name.len() >= 3 && variants.iter().any(|v| is(v, "try", false)) {
        return Some("try");
    }
    (name.len() >= 5 && variants.iter().any(|v| is(v, "catch", true))).then_some("catch")
}

fn scan_file_for_macros_and_fns(
    source: &str,
    defs: &mut FastMap<String, Vec<MacroDef>>,
    real_fns: &mut FastSet<String>,
) {
    let lines: Vec<&str> = source.lines().collect();
    let mut idx = 0usize;
    while idx < lines.len() {
        let line = lines[idx];
        let trimmed = line.trim_start();
        if let Some(after_hash) = trimmed.strip_prefix('#') {
            let after_ws = after_hash.trim_start();
            if let Some(rest0) = after_ws.strip_prefix("define") {
                if rest0.is_empty() || rest0.as_bytes()[0].is_ascii_whitespace() {
                    let mut full = rest0.trim_start().to_string();
                    while full.ends_with('\\') && idx + 1 < lines.len() {
                        full.pop();
                        idx += 1;
                        full.push(' ');
                        full.push_str(lines[idx].trim());
                    }
                    let fb = full.as_bytes();
                    let mut ni = 0usize;
                    while ni < fb.len() && (fb[ni].is_ascii_alphanumeric() || fb[ni] == b'_') {
                        ni += 1;
                    }
                    if ni >= 3 {
                        let name = &full[..ni];
                        if !is_cpp_keyword_name(name)
                            && name.bytes().any(|c| c.is_ascii_uppercase())
                        {
                            let (is_func, body) = if ni < fb.len() && fb[ni] == b'(' {
                                // Function-like macro: skip parameter list `(...)`
                                let mut j = ni + 1;
                                while j < fb.len() && fb[j] != b')' {
                                    j += 1;
                                }
                                let body_str = if j < fb.len() {
                                    full[j + 1..].trim().to_string()
                                } else {
                                    String::new()
                                };
                                (true, body_str)
                            } else {
                                (false, full[ni..].trim().to_string())
                            };
                            defs.entry(name.to_string())
                                .or_default()
                                .push(MacroDef { is_func, body });
                        }
                    }
                }
            }
            idx += 1;
            continue;
        }
        // Lightweight heuristic to record real function definition names (protects `CRT_setMouse` etc.)
        if !trimmed.starts_with("//") && !trimmed.starts_with('*') && trimmed.contains('(') {
            if let Some(paren_pos) = trimmed.find('(') {
                let before = trimmed[..paren_pos].trim_end();
                // `rfind` gives the START of the separator, which can be several bytes long (`←`).
                let ident_start = before
                    .char_indices()
                    .rev()
                    .find(|(_, c)| !(c.is_ascii_alphanumeric() || *c == '_'))
                    .map(|(p, c)| p + c.len_utf8())
                    .unwrap_or(0);
                let cand = &before[ident_start..];
                // A definition has its return type before the name. A line that starts with the
                // name, or has it after `)` or `const`, goes on from the line above:
                // `    EXCLUSIVE_LOCKS_REQUIRED(cs_main)`.
                let head = before[..ident_start].trim_end();
                let goes_on = head.is_empty()
                    || head.ends_with(')')
                    || ["const", "noexcept", "override", "final"]
                        .iter()
                        .any(|word| head.rsplit(|c: char| !c.is_alphanumeric()).next() == Some(word));
                // `int count GUARDED_BY(mutex){0}; // text`: the parameters of a function are types.
                let given = &trimmed[paren_pos + 1..];
                let given = given.split(')').next().unwrap_or(given).trim();
                let is_one_word = !given.is_empty() && given != "void" && !given.contains(|c: char| c.is_whitespace() || c == ',');
                if cand.len() >= 3
                    && !goes_on
                    && !is_one_word
                    && cand.bytes().any(|c| c.is_ascii_uppercase())
                    && !is_cpp_keyword_name(cand)
                    && !trimmed[paren_pos..].trim_end().ends_with(';')
                {
                    real_fns.insert(cand.to_string());
                }
            }
        }
        idx += 1;
    }
}

/// Scan all C/C++ files in the repo to compute header language preference and no-op macro set.
/// Returns an empty default `CppRepoContext` immediately (0 ms) when the repo has no C/C++ files.
pub fn scan_cpp_repo_context(repo_files: &[(PathBuf, String, i64, i64)]) -> CppRepoContext {
    let mut c_count = 0usize;
    let mut cpp_count = 0usize;
    let mut c_cpp_paths: Vec<&PathBuf> = Vec::new();
    for (abs, rel, _, size) in repo_files {
        let ext = Path::new(rel)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        match ext.as_str() {
            "c" => {
                c_count += 1;
                if *size as u64 <= MAX_MACRO_FILE {
                    c_cpp_paths.push(abs);
                }
            }
            "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" => {
                cpp_count += 1;
                if *size as u64 <= MAX_MACRO_FILE {
                    c_cpp_paths.push(abs);
                }
            }
            "h" => {
                if *size as u64 <= MAX_MACRO_FILE {
                    c_cpp_paths.push(abs);
                }
            }
            _ => {}
        }
    }
    if c_cpp_paths.is_empty() {
        return CppRepoContext::default();
    }
    scan_cpp_paths(&c_cpp_paths, cpp_count > c_count)
}

pub fn scan_cpp_paths(paths: &[&PathBuf], repo_prefers_cpp: bool) -> CppRepoContext {
    // Every file is read before the first one is parsed, so on one core this is all the others wait
    // for. The order in which the parts are put together makes no difference below.
    type Found = (FastMap<String, Vec<MacroDef>>, FastSet<String>);
    let (defs, real_fns) = paths
        .par_iter()
        .fold(Found::default, |mut found, abs| {
            if let Ok(src) = fs::read_to_string(abs) {
                scan_file_for_macros_and_fns(&src, &mut found.0, &mut found.1);
            }
            found
        })
        .reduce(Found::default, |a, b| {
            let (mut all, part) = if a.0.len() >= b.0.len() { (a, b) } else { (b, a) };
            for (name, variants) in part.0 {
                all.0.entry(name).or_default().extend(variants);
            }
            all.1.extend(part.1);
            all
        });

    let mut noop_obj: FastSet<String> = FastSet::default();
    let mut noop_fn: FastSet<String> = FastSet::default();
    for _ in 0..6 {
        let mut changed = false;
        for (name, variants) in &defs {
            if noop_obj.contains(name) || noop_fn.contains(name) {
                continue;
            }
            let any_func = variants.iter().any(|v| v.is_func);
            let all_func = variants.iter().all(|v| v.is_func);
            if any_func && !all_func {
                continue;
            }
            if all_func && real_fns.contains(name) {
                continue;
            }
            if variants
                .iter()
                .all(|v| body_is_noop_macro(name, &v.body, &noop_obj, &noop_fn))
            {
                if all_func {
                    noop_fn.insert(name.clone());
                } else {
                    noop_obj.insert(name.clone());
                }
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    let try_macros: FastMap<String, &'static str> =
        defs.iter().filter_map(|(name, variants)| Some((name.clone(), try_or_catch(name, variants)?))).collect();

    let mut sorted_names: Vec<String> = noop_obj
        .iter()
        .map(|s| format!("O:{s}"))
        .chain(noop_fn.iter().map(|s| format!("F:{s}")))
        .chain(try_macros.iter().map(|(s, word)| format!("{word}:{s}")))
        .collect();
    sorted_names.sort();
    let mut hasher = blake3::Hasher::new();
    hasher.update(if repo_prefers_cpp { b"cpp\n" } else { b"c\n" });
    for s in &sorted_names {
        hasher.update(s.as_bytes());
        hasher.update(b"\n");
    }
    let fingerprint = hasher.finalize().to_hex().to_string();

    CppRepoContext {
        has_c_or_cpp: true,
        repo_prefers_cpp,
        noop_object_macros: noop_obj,
        noop_func_macros: noop_fn,
        try_macros,
        fingerprint,
    }
}

/// Blank uses of no-op macros in C/C++ source to spaces, keeping exact byte length and newlines.
/// Skips preprocessor directives (`#...`), comments (`//...`, `/*...*/`), and string/char literals.
/// Returns `None` when nothing changes.
///
/// Some uses of a name are a macro whatever it stands for, because no C or C++ has them, and the
/// parser would lose the class around them: one that ends a block without a `;`
/// (`int x; MAKE_MEMBERS }`), one behind `public` (`public Q_SLOTS:`), one between a finished
/// statement and a word that starts the next (`QT_END_NAMESPACE class Window {`), one in front
/// of the name of a class (`class LIB_API Window {`, `class CAPABILITY("mutex") Mutex {`), and one with arguments that stands alone
/// between the members of a class (`Q_PROPERTY(int size READ size)`).
pub fn blank_noop_macros(source: &str, ctx: &CppRepoContext) -> Option<String> {
    match keep_one_branch(source) {
        Some(kept) => Some(blank_names(&kept, ctx).unwrap_or(kept)),
        None => blank_names(source, ctx),
    }
}

/// Where the literal that starts at `i` ends: `"a"`, `'a'`, `R"(a)"`. `None` for the `'` of
/// `1'000`.
fn literal_end(b: &[u8], i: usize) -> Option<usize> {
    let quote = b[i];
    if quote == b'\'' && i > 0 && b[i - 1].is_ascii_hexdigit() && b.get(i + 2) != Some(&b'\'') && b.get(i + 1) != Some(&b'\\') {
        return None;
    }
    // `STR"(a"` is no raw string.
    let raw = |b: &[u8]| b.strip_suffix(b"R").is_some_and(|b| !b.last().is_some_and(|c| c.is_ascii_alphanumeric() && !b"uUL8".contains(c) || *c == b'_'));
    if quote == b'"' && raw(&b[..i]) {
        let open = b[i..].iter().take(18).position(|c| *c == b'(')?;
        let close: Vec<u8> = [b")", &b[i + 1..i + open], b"\""].concat();
        let end = b[i + open..].windows(close.len()).position(|w| w == close);
        return Some(end.map_or(b.len(), |end| i + open + end + close.len()));
    }
    let mut at = i + 1;
    while at < b.len() && b[at] != b'\n' {
        match b[at] {
            b'\\' => at += 1,
            c if c == quote => return Some(at + 1),
            _ => {}
        }
        at += 1;
    }
    Some(at.min(b.len()))
}

/// The end of the preprocessor line that starts at `i`, with the lines that it goes on in.
fn directive_end(b: &[u8], mut i: usize) -> usize {
    // The last character of the line that is no space.
    let mut last = 0;
    while i < b.len() {
        match b[i] {
            b'\n' if last != b'\\' => break,
            b'\n' => last = 0,
            c if !c.is_ascii_whitespace() => last = c,
            _ => {}
        }
        i += 1;
    }
    i
}

/// The text behind the comment that starts at `i`, or `None` when none does.
fn comment_end(b: &[u8], i: usize) -> Option<usize> {
    match (b[i], b.get(i + 1)) {
        (b'/', Some(b'/')) => Some(b[i..].iter().position(|c| *c == b'\n').map_or(b.len(), |end| i + end)),
        (b'/', Some(b'*')) => Some(b[i + 2..].windows(2).position(|w| w == b"*/").map_or(b.len(), |end| i + end + 4)),
        _ => None,
    }
}

/// What follows the spaces, the comments and the preprocessor lines at the start of the text.
fn next_code(text: &[u8]) -> &[u8] {
    let mut next = text.trim_ascii_start();
    while let Some(first) = next.first() {
        let end = if *first == b'#' { Some(directive_end(next, 0)) } else { comment_end(next, 0) };
        let Some(end) = end else { break };
        next = next[end.min(next.len())..].trim_ascii_start();
    }
    next
}

/// Each `(` that is closed, and the place behind its `)`, in the order of the text.
fn paren_ends(b: &[u8]) -> Vec<(u32, u32)> {
    let (mut open, mut ends, mut i): (Vec<u32>, Vec<(u32, u32)>, usize) = Default::default();
    let mut line_start = true;
    while i < b.len() {
        if let Some(end) = if line_start && b[i] == b'#' { Some(directive_end(b, i)) } else { comment_end(b, i) } {
            i = end;
            continue;
        }
        line_start = b[i] == b'\n' || line_start && b[i].is_ascii_whitespace();
        match b[i] {
            b'"' | b'\'' => {
                i = literal_end(b, i).unwrap_or(i + 1);
                continue;
            }
            b'(' => open.push(i as u32),
            b')' => ends.extend(open.pop().map(|open| (open, i as u32 + 1))),
            _ => {}
        }
        i += 1;
    }
    ends.sort_unstable();
    ends
}

/// A branch of an `#if`.
struct Branch {
    /// Its `#if`, `#elif` or `#else` line.
    line: (usize, usize),
    end: usize,
    /// `#if 0`
    never: bool,
    /// It closes a bracket that it did not open.
    closes: bool,
    /// How many brackets it leaves open.
    net: i32,
    /// Its last character, 0 when it is empty, and where that is.
    last: u8,
    last_at: usize,
    /// It has a `;` or a block.
    statements: bool,
}

impl Branch {
    /// It closes what it opens, and nothing else.
    fn balanced(&self) -> bool {
        self.net == 0 && !self.closes
    }
}

/// How the code of a branch can stand behind the branch that is kept.
enum Beside {
    /// `if (a)` / `if (b)`, `|| a()` / `|| b()`
    AsItIs,
    /// `x = a()` / `b()` with a `+` between them.
    Joined,
    /// `if (a) {` / `if (b) {` without the second `{`, which is here.
    Without(usize),
}

/// What of a branch can stay, so that its calls are still seen. `None` when it is another head of
/// the same function, or a part of a list: that one says nothing new or breaks the tree.
fn beside(b: &[u8], before: u8, after: u8, branch: &Branch) -> Option<Beside> {
    let code = next_code(&b[branch.line.1..branch.end]);
    let word = code.split(|c| !c.is_ascii_alphabetic()).next().unwrap_or(&[]);
    if branch.never || branch.closes || !code.contains(&b'(') {
        return None;
    }
    if matches!(word, b"if" | b"while" | b"for" | b"switch") {
        return match (branch.net, branch.last) {
            (0, b')') => Some(Beside::AsItIs),
            (1, b'{') => Some(Beside::Without(branch.last_at)),
            _ => None,
        };
    }
    let operator = |c: u8| b"=&|+-*/%?<>!^(,[".contains(&c);
    // `template <class T>` and `char *` stand in front of the name of a function.
    let in_value = operator(before) && !matches!(before, b'<' | b'>' | b'*');
    let goes_on = code.first().is_some_and(|&c| operator(c) && c != b'(');
    if branch.net != 0 || !(in_value || goes_on) {
        return None;
    }
    let apart = goes_on || operator(after) || after == 0;
    Some(if apart { Beside::AsItIs } else { Beside::Joined })
}

/// The lines of an `#if` that become spaces so that the rest is code: the `#` lines around a part of a
/// statement or of a list, and the branches that cannot stand beside the one that is kept. The `#`
/// in `joined` become a `+`.
fn blank_branches(b: &[u8], before: u8, branches: &[Branch], blank: &mut Vec<(usize, usize)>, joined: &mut Vec<usize>) -> Option<usize> {
    let kept = branches.iter().position(|branch| !branch.never).unwrap_or(0);
    if branches.iter().all(Branch::balanced) {
        let whole = branches.iter().all(|branch| matches!(branch.last, 0 | b';' | b'}' | b':'));
        if whole && !matches!(before, b',' | b'(' | b'=' | b'&' | b'|' | b'+' | b'?') {
            return None;
        }
        // `{ A,` / `#ifdef X` / `B,` / `#endif`
        if branches.iter().all(|branch| matches!(branch.last, 0 | b',')) {
            blank.extend(branches.iter().map(|branch| branch.line));
            return Some(kept);
        }
        // Whole functions of another branch are worth more than the part of a statement.
        if branches.iter().enumerate().any(|(at, branch)| at != kept && branch.statements) {
            return None;
        }
    }
    let mut after = branches[kept].last;
    for (at, branch) in branches.iter().enumerate() {
        blank.push(branch.line);
        if at == kept {
            continue;
        }
        match beside(b, before, after, branch).filter(|_| at > kept) {
            Some(how) => {
                match how {
                    Beside::AsItIs => {}
                    Beside::Joined => joined.push(branch.line.0),
                    Beside::Without(brace) => blank.push((brace, brace + 1)),
                }
                after = branch.last;
            }
            None => blank.push((branch.line.0, branch.end)),
        }
    }
    Some(kept)
}

/// An `#if` around less than whole statements breaks the tree of the whole file. See
/// `blank_branches`.
fn keep_one_branch(source: &str) -> Option<String> {
    if !source.contains("#if") && !source.contains("# if") {
        return None;
    }
    let b = source.as_bytes();
    let (mut blank, mut joined): (Vec<(usize, usize)>, Vec<usize>) = Default::default();
    // The branches of each `#if` around, with what was known in front of it: the open brackets, the
    // character, whether there were statements, and the fewest open brackets.
    let mut open: Vec<(Vec<Branch>, i32, u8, bool, i32)> = Vec::new();
    let (mut depth, mut lowest, mut last, mut last_at, mut statements) = (0i32, 0i32, 0u8, 0, false);
    let mut line_start = true;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if let Some(end) = comment_end(b, i) {
            i = end;
            continue;
        }
        if c.is_ascii_whitespace() {
            line_start |= c == b'\n';
            i += 1;
            continue;
        }
        if c == b'#' && line_start {
            let end = directive_end(b, i);
            let text = source[i + 1..end].trim_start();
            let word = text.split(|c: char| !c.is_ascii_alphabetic()).next().unwrap_or("");
            let next = matches!(word, "elif" | "elifdef" | "elifndef" | "else");
            if next || word == "endif" {
                if let Some((branches, start, ..)) = open.last_mut() {
                    if let Some(branch) = branches.last_mut() {
                        branch.end = i;
                        branch.closes = lowest < *start;
                        (branch.net, branch.statements) = (depth - *start, statements);
                        (branch.last, branch.last_at) = (last, last_at);
                    }
                    // Each branch starts where the first one did.
                    (depth, lowest) = (*start, *start);
                }
            }
            if matches!(word, "if" | "ifdef" | "ifndef") {
                let returned = last == b'n' && b[..=last_at].ends_with(b"return");
                open.push((Vec::new(), depth, if returned { b'=' } else { last }, statements, lowest));
                lowest = depth;
            }
            if next || matches!(word, "if" | "ifdef" | "ifndef") {
                (last, statements) = (0, false);
                if let Some((branches, ..)) = open.last_mut() {
                    let condition = text[word.len()..].split("//").next().unwrap_or("").split("/*").next().unwrap_or("");
                    let never = word == "if" && condition.trim() == "0";
                    branches.push(Branch { line: (i, end), end, never, closes: false, net: 0, last: 0, last_at: 0, statements: false });
                }
            }
            if word == "endif" {
                if let Some((branches, start, before, outer, outer_lowest)) = open.pop() {
                    let kept = blank_branches(b, before, &branches, &mut blank, &mut joined);
                    if kept.is_some() {
                        blank.push((i, end));
                    }
                    let kept = &branches[kept.unwrap_or(0)];
                    depth = start + kept.net;
                    lowest = outer_lowest.min(depth);
                    last = if kept.last == 0 { before } else { kept.last };
                    statements = outer || branches.iter().any(|branch| branch.statements);
                }
            }
            i = end;
            continue;
        }
        line_start = false;
        (last, last_at) = (c, i);
        i += 1;
        match c {
            b'"' | b'\'' => i = literal_end(b, i - 1).unwrap_or(i),
            b'{' | b'(' | b'[' => {
                statements |= c == b'{';
                depth += 1;
            }
            b'}' | b')' | b']' => {
                statements |= c == b'}';
                depth -= 1;
                lowest = lowest.min(depth);
            }
            b';' => statements = true,
            _ => {}
        }
    }
    if blank.is_empty() {
        return None;
    }
    let mut out = b.to_vec();
    for (from, to) in blank {
        out[from..to].iter_mut().filter(|c| !matches!(**c, b'\n' | b'\r')).for_each(|c| *c = b' ');
    }
    for at in joined {
        out[at] = b'+';
    }
    // Only whole characters became spaces.
    String::from_utf8(out).ok()
}

/// `QT_BEGIN_NAMESPACE`
fn is_macro_name(name: &str) -> bool {
    name.bytes().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_')
}

/// Whether the text behind a `{` is the body of a class, not a value: `struct MY_TYPE Value{1};`.
fn is_class_body(body: &[u8]) -> bool {
    let first = next_code(body);
    let end = first.iter().find(|c| b";:{}#".contains(c));
    first.first() != Some(&b'{') && (end != Some(&b'}') || first.first() == Some(&b'}'))
}

/// Whether the text starts with the name of a class and what follows it: `Window : public Base`,
/// `Window {`. `struct TM_DATA now{}` is a variable.
fn starts_class(text: &[u8]) -> bool {
    let is_word = |c: &u8| c.is_ascii_alphanumeric() || *c == b'_';
    let (name, rest) = text.split_at(text.iter().position(|c| !is_word(c)).unwrap_or(text.len()));
    if name.is_empty() {
        return false;
    }
    let rest = rest.trim_ascii_start();
    let is_final = rest.strip_prefix(b"final").filter(|rest| rest.first().is_some_and(|c| !is_word(c)));
    match is_final.unwrap_or(rest).trim_ascii_start() {
        [b':', b':', ..] => false,
        [b':', ..] => true,
        [b'{', body @ ..] => is_final.is_some() || name.first().is_some_and(u8::is_ascii_uppercase) && is_class_body(body),
        _ => false,
    }
}

/// Whether the text starts with a word that cannot stand behind the type of a variable.
fn starts_statement(text: &[u8]) -> bool {
    let word = text.split(|c| !(c.is_ascii_alphanumeric() || *c == b'_')).next().unwrap_or(&[]);
    matches!(
        word,
        b"class" | b"struct" | b"union" | b"enum" | b"namespace" | b"template" | b"using" | b"typedef" | b"friend"
            | b"public" | b"private" | b"protected"
    )
}

/// Whether the text is a function with its type: `int is_tree(..)`. One word may be the name behind
/// the type `GLOBAL(int)`, and `int a;` the parameter of an old function.
fn starts_function(text: &[u8]) -> bool {
    let head = text.split(|c| matches!(c, b'(' | b';' | b'{' | b'}' | b'=' | b'#' | b'"')).next().unwrap_or(&[]);
    let words = head.split(|c| !(c.is_ascii_alphanumeric() || *c == b'_')).filter(|word| !word.is_empty()).count();
    text.get(head.len()) == Some(&b'(') && words > 1 && text[0].is_ascii_alphabetic()
}

/// Whether the text is a new member or the end of the class, not the rest of a function.
fn starts_member(text: &[u8]) -> bool {
    let word = text.split(|c| !(c.is_ascii_alphanumeric() || *c == b'_')).next().unwrap_or(&[]);
    match text.first() {
        Some(b'}' | b'~' | b'[') => true,
        Some(c) if c.is_ascii_alphabetic() || *c == b'_' => {
            !matches!(word, b"const" | b"noexcept" | b"override" | b"final" | b"volatile" | b"throw" | b"try" | b"requires" | b"mutable")
        }
        _ => false,
    }
}

fn blank_names(source: &str, ctx: &CppRepoContext) -> Option<String> {
    let b = source.as_bytes();
    // What stands before the name: the last byte that is no space, and the word that ends there.
    let mut before = 0u8;
    let mut last_word = "";
    // The class that each block around is the body of, and the one that the next block is.
    let mut class_bodies: Vec<Option<&str>> = Vec::new();
    let mut class_head: Option<&str> = None;
    // `void run(struct List *list) {` is no head of a class.
    let mut in_parens = 0usize;
    // The `)` of a macro line that was made a statement.
    let mut statement_end = usize::MAX;
    let n = b.len();
    let mut out: Option<Vec<u8>> = None;
    let parens = std::cell::OnceCell::new();
    let paren_end = |open: usize| {
        let ends: &Vec<(u32, u32)> = parens.get_or_init(|| paren_ends(b));
        let at = ends.binary_search_by_key(&(open as u32), |&(from, _)| from).ok()?;
        Some(ends[at].1 as usize)
    };
    // Whether a function follows at `at`, after more lines like `EXPORT_TABLE(a)`. Such lines come in
    // long rows, so the end of the last row is kept with its answer.
    let row = std::cell::Cell::new((0, false));
    let before_function = |at: usize| {
        if at < row.get().0 {
            return row.get().1;
        }
        let mut next = &b[at..];
        loop {
            let name = next.split(|c| !(c.is_ascii_alphanumeric() || *c == b'_')).next().unwrap_or(&[]);
            let open = n - next_code(&next[name.len()..]).len();
            let is_macro = name.len() > 3 && b.get(open) == Some(&b'(') && std::str::from_utf8(name).is_ok_and(is_macro_name);
            let Some(end) = is_macro.then(|| paren_end(open)).flatten() else { break };
            next = next_code(&b[end..]);
        }
        let is_function = starts_function(next);
        row.set((n - next.len(), is_function));
        is_function
    };
    let mut i = 0usize;
    let mut at_line_start = true;

    while i < n {
        let c = b[i];
        // Skip comments
        if c == b'/' && i + 1 < n {
            if b[i + 1] == b'/' {
                i += 2;
                while i < n && b[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            if b[i + 1] == b'*' {
                i += 2;
                while i + 1 < n && !(b[i] == b'*' && b[i + 1] == b'/') {
                    if b[i] == b'\n' {
                        at_line_start = true;
                    }
                    i += 1;
                }
                i = (i + 2).min(n);
                continue;
            }
        }
        // Skip string / char literals
        if c == b'"' || c == b'\'' {
            at_line_start = false;
            (before, last_word) = (c, "");
            i = literal_end(b, i).unwrap_or(i + 1);
            continue;
        }
        if c == b'\n' {
            at_line_start = true;
            i += 1;
            continue;
        }
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        // Skip preprocessor directives (including `\` line continuations)
        if at_line_start && c == b'#' {
            at_line_start = false;
            while i < n {
                if b[i] == b'\n' {
                    let prev_non_cr = if i > 0 && b[i - 1] == b'\r' {
                        i.saturating_sub(2)
                    } else {
                        i.saturating_sub(1)
                    };
                    if i > 0 && b[prev_non_cr] == b'\\' {
                        i += 1;
                        continue;
                    }
                    at_line_start = true;
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }

        if c.is_ascii_alphabetic() || c == b'_' {
            at_line_start = false;
            let start = i;
            i += 1;
            while i < n && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            let ident = &source[start..i];
            if let Some(word) = ctx.try_macros.get(ident) {
                let name = &mut out.get_or_insert_with(|| b.to_vec())[start..i];
                name.fill(b' ');
                name[..word.len()].copy_from_slice(word.as_bytes());
                (before, last_word) = (b'a', word);
                continue;
            }
            let next = next_code(&b[i..]);
            let of_class = matches!(last_word, "class" | "struct" | "union") && ident.contains('_') && is_macro_name(ident);
            let whole = match next.first() {
                Some(b'}') => matches!(before, b';' | b'}'),
                Some(b':') => matches!(last_word, "public" | "protected" | "private") && next.get(1) != Some(&b':'),
                Some(b'A'..=b'Z' | b'a'..=b'z' | b'_') if of_class => starts_class(next),
                Some(b'a'..=b'z') => matches!(before, 0 | b';' | b'{' | b'}') && ident.len() > 3 && is_macro_name(ident) && starts_statement(next),
                _ => false,
            };
            let noop = ctx.noop_func_macros.contains(ident) || matches!(ident, "__attribute__" | "__declspec");
            let alone = matches!(before, 0 | b';' | b'{' | b'}' | b':') && ident.len() > 3 && is_macro_name(ident);
            let end = if next.first() == Some(&b'(') && (noop || alone || of_class) {
                paren_end(n - next.len()).filter(|end| {
                    let after = next_code(&b[*end..]);
                    // `DATA(int a) MY_ATTR {}` in `DATA` is a constructor.
                    let in_class = class_bodies.last().copied().flatten().is_some_and(|class| class != ident);
                    let is_apart = starts_statement(after)
                        || in_class && starts_member(after)
                        || class_bodies.is_empty() && before_function(n - after.len());
                    noop || of_class && starts_class(after) || alone && is_apart
                })
            } else {
                (whole || ctx.noop_object_macros.contains(ident)).then_some(i)
            };
            let Some(end) = end else {
                if matches!(ident, "class" | "struct" | "union") && last_word != "enum" && in_parens == 0 {
                    class_head = Some("");
                } else if class_head == Some("") {
                    class_head = Some(ident);
                }
                (before, last_word) = (b'a', ident);
                continue;
            };
            let buf = out.get_or_insert_with(|| b.to_vec());
            // `DEBUG_PRINT("%d", compute(1))` without a `;`: the calls in it are made there. It becomes
            // `_= "%d", compute(1);`, which cannot be read as a declaration.
            let open = n - next.len();
            let in_class = matches!(class_bodies.last(), Some(Some(_)));
            let has_calls = alone && !noop && !in_class && end > open + 1 && b[open + 1..end - 1].contains(&b'(');
            for byte in &mut buf[start..if has_calls { open } else { end }] {
                if !matches!(*byte, b'\n' | b'\r') {
                    *byte = b' ';
                }
            }
            if has_calls {
                (buf[start], buf[open], buf[end - 1]) = (b'_', b'=', b';');
                statement_end = end - 1;
            }
            i = if has_calls { open + 1 } else { end };
            continue;
        }

        let c = if i == statement_end { b';' } else { c };
        match c {
            b'{' => {
                class_bodies.push(class_head.take());
                in_parens = 0;
            }
            b'}' => {
                class_bodies.pop();
                class_head = None;
            }
            b'(' => (class_head, in_parens) = (None, in_parens + 1),
            b')' => in_parens = in_parens.saturating_sub(1),
            b';' | b'=' => class_head = None,
            _ => {}
        }
        at_line_start = false;
        (before, last_word) = (c, "");
        i += 1;
    }

    out.map(|v| {
        String::from_utf8(v).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
    })
}
