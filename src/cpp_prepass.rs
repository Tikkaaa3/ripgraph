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
                if cand.len() >= 3
                    && !goes_on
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

    let mut sorted_names: Vec<String> = noop_obj
        .iter()
        .map(|s| format!("O:{s}"))
        .chain(noop_fn.iter().map(|s| format!("F:{s}")))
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
        fingerprint,
    }
}

/// Blank uses of no-op macros in C/C++ source to spaces, keeping exact byte length and newlines.
/// Skips preprocessor directives (`#...`), comments (`//...`, `/*...*/`), and string/char literals.
/// Returns `None` when nothing changes.
pub fn blank_noop_macros(source: &str, ctx: &CppRepoContext) -> Option<String> {
    if ctx.noop_object_macros.is_empty() && ctx.noop_func_macros.is_empty() {
        return None;
    }
    let b = source.as_bytes();
    let n = b.len();
    let mut out: Option<Vec<u8>> = None;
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
            at_line_start = false;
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
            if ctx.noop_func_macros.contains(ident) {
                let mut j = i;
                while j < n && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < n && b[j] == b'(' {
                    let mut depth = 0i32;
                    let mut quote: Option<u8> = None;
                    let mut end = None;
                    let mut k = j;
                    while k < n {
                        let ch = b[k];
                        if let Some(q) = quote {
                            if ch == b'\\' {
                                k += 2;
                                continue;
                            }
                            if ch == q {
                                quote = None;
                            }
                            k += 1;
                            continue;
                        }
                        match ch {
                            b'"' | b'\'' => quote = Some(ch),
                            b'(' => depth += 1,
                            b')' => {
                                depth -= 1;
                                if depth == 0 {
                                    end = Some(k);
                                    break;
                                }
                            }
                            _ => {}
                        }
                        k += 1;
                    }
                    if let Some(end_pos) = end {
                        let buf = out.get_or_insert_with(|| b.to_vec());
                        for byte in &mut buf[start..=end_pos] {
                            if !matches!(*byte, b'\n' | b'\r') {
                                *byte = b' ';
                            }
                        }
                        i = end_pos + 1;
                    }
                }
            } else if ctx.noop_object_macros.contains(ident) {
                let buf = out.get_or_insert_with(|| b.to_vec());
                for byte in &mut buf[start..i] {
                    if !matches!(*byte, b'\n' | b'\r') {
                        *byte = b' ';
                    }
                }
            }
            continue;
        }

        at_line_start = false;
        i += 1;
    }

    out.map(|v| {
        String::from_utf8(v).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
    })
}
