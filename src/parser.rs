use crate::c_macros;
use crate::go_types::{anonymous_struct, bare, made_type, nth, written_type, GO_VALUE};
use crate::model::StrCc as _;
use crate::model::{
    FastMap, FastSet, Language, ParsedCall, ParsedFile, ParsedImport, ParsedSymbol, SkipReason,
    SymbolKind,
};
use crate::parser_tables::{
    LangTables, KF_CALL, KF_CONTEXT, KF_FIELD_TYPE, KF_IMPORT, KF_LANG_EXTRA, KF_LITERAL,
    KF_LOCAL_BIND, KF_SYMBOL, KF_TS_IDENT, KF_TS_TYPE_IDENT, KF_TYPE_REF,
};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::UNIX_EPOCH;
use tree_sitter::{Node, Parser};

static WARNED_GRAMMAR_FAILURES: AtomicU32 = AtomicU32::new(0);

fn warn_grammar_failure_once(language: Language, err: &str) {
    let bit = 1u32.checked_shl(language.as_code() as u32).unwrap_or(0);
    if bit == 0 || (WARNED_GRAMMAR_FAILURES.fetch_or(bit, Ordering::Relaxed) & bit) == 0 {
        eprintln!(
            "[ripgraph] warning: failed to load {} tree-sitter grammar: {}",
            language.as_str(),
            err
        );
    }
}

/// Single unified grammar table shared by the parser pool, `doctor`, and smoke tests.
pub fn ts_language(language: Language) -> Option<tree_sitter::Language> {
    match language {
        Language::Rust => Some(tree_sitter_rust::LANGUAGE.into()),
        Language::TypeScript => Some(tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()),
        Language::Tsx => Some(tree_sitter_typescript::LANGUAGE_TSX.into()),
        Language::JavaScript => Some(tree_sitter_javascript::LANGUAGE.into()),
        Language::Python => Some(tree_sitter_python::LANGUAGE.into()),
        Language::Go => Some(tree_sitter_go::LANGUAGE.into()),
        Language::CSharp => Some(tree_sitter_c_sharp::LANGUAGE.into()),
        Language::Java => Some(tree_sitter_java::LANGUAGE.into()),
        Language::C => Some(tree_sitter_c::LANGUAGE.into()),
        Language::Cpp => Some(tree_sitter_cpp::LANGUAGE.into()),
        Language::Ruby => Some(tree_sitter_ruby::LANGUAGE.into()),
        Language::Php => Some(tree_sitter_php::LANGUAGE_PHP.into()),
        Language::Kotlin => Some(tree_sitter_kotlin_ng::LANGUAGE.into()),
        Language::Swift => Some(tree_sitter_swift::LANGUAGE.into()),
        Language::PowerShell
        | Language::Shell
        | Language::Sql
        | Language::Markdown
        | Language::Unknown => None,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GrammarStatus {
    pub language: String,
    pub abi_version: Option<usize>,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Probe every tree-sitter grammar in `Language::ALL` using the unified `ts_language()` table.
pub fn grammar_statuses() -> Vec<GrammarStatus> {
    let mut out = Vec::new();
    for &lang in Language::ALL {
        let Some(ts_lang) = ts_language(lang) else {
            continue;
        };
        let abi = ts_lang.abi_version();
        let mut p = Parser::new();
        match p.set_language(&ts_lang) {
            Ok(()) => out.push(GrammarStatus {
                language: lang.as_str().to_string(),
                abi_version: Some(abi),
                ok: true,
                error: None,
            }),
            Err(e) => out.push(GrammarStatus {
                language: lang.as_str().to_string(),
                abi_version: Some(abi),
                ok: false,
                error: Some(e.to_string()),
            }),
        }
    }
    out
}

#[derive(Debug, Clone)]
pub enum ParseOutcome {
    Parsed(ParsedFile),
    Skipped {
        reason: SkipReason,
        language: Language,
        detail: Option<String>,
    },
}

thread_local! {
    static TS_PARSER_POOL: RefCell<HashMap<Language, std::result::Result<(Parser, &'static LangTables), String>>> =
        RefCell::new(HashMap::new());
}

pub fn detect_is_test(rel_path: &str) -> bool {
    let lower = rel_path.to_ascii_lowercase().replace('\\', "/");
    let file_name = lower.rsplit('/').next().unwrap_or(lower.as_str());
    lower.starts_with("test/")
        || lower.starts_with("tests/")
        || lower.starts_with("testing/")
        || lower.starts_with("__tests__/")
        || lower.starts_with("integration/")
        || lower.starts_with("e2e/")
        || lower.starts_with("sample/")
        || lower.starts_with("samples/")
        || ((lower.starts_with("doc/") || lower.starts_with("docs/"))
            && (lower.contains("/example/") || lower.contains("/examples/")))
        || lower.starts_with("fixtures/")
        || lower.starts_with("__fixtures__/")
        || lower.starts_with("benchmarks/")
        || lower.contains("/test/")
        || lower.contains("/tests/")
        || lower.contains("/testing/")
        || lower.contains("/__tests__/")
        || lower.contains("/integration/")
        || lower.contains("/e2e/")
        || lower.contains("/sample/")
        || lower.contains("/samples/")
        || lower.contains("/fixtures/")
        || lower.contains("/__fixtures__/")
        || lower.contains("/benchmarks/")
        || lower.contains("/commontest/")
        || lower.contains("/jvmtest/")
        || lower.contains("/androidtest/")
        || lower.contains("/nativetest/")
        || lower.contains("/jstest/")
        || lower.contains("/iostest/")
        || lower.contains("/appletest/")
        || lower.contains("/linuxtest/")
        || lower.contains("/macostest/")
        || lower.contains("/mingwtest/")
        || lower.contains(".test.")
        || lower.contains(".tests.")
        || lower.contains(".spec.")
        || lower.contains(".specs.")
        || lower.contains(".e2e-spec.")
        || lower.contains("_test.")
        || lower.contains("_tests.")
        || lower.contains("_spec.")
        || lower.contains("_specs.")
        || file_name == "tests.py"
        || file_name == "test.py"
        || file_name == "testutils.rs"
        || file_name == "test_utils.rs"
        || file_name == "test_helpers.rs"
        || file_name == "test_support.rs"
        || file_name.starts_with("test_")
        || file_name.starts_with("tests_")
        || file_name.ends_with("_test_helpers.rs")
        || file_name.ends_with("_test_utils.rs")
        || file_name.ends_with("test.kt")
        || file_name.ends_with("tests.kt")
        || file_name.ends_with("test.swift")
        || file_name.ends_with("tests.swift")
}

fn build_file_fts_text(source: &str, is_test: bool) -> String {
    let max_chars = if is_test { 4_096 } else { 64_000 };
    let mut out = String::with_capacity(source.len().min(max_chars));
    let mut prev_ws = true;
    let bytes = source.as_bytes();
    let mut i = 0usize;
    let n = bytes.len();
    while i < n && out.len() < max_chars {
        let b = bytes[i];
        if b < 0x80 {
            if b.is_ascii_whitespace() {
                if !prev_ws {
                    out.push(' ');
                    prev_ws = true;
                }
                i += 1;
            } else {
                let start = i;
                i += 1;
                while i < n && bytes[i] < 0x80 && !bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                let seg = &source[start..i];
                let rem = max_chars - out.len();
                if seg.len() <= rem {
                    out.push_str(seg);
                } else {
                    out.push_str(&seg[..rem]);
                    break;
                }
                prev_ws = false;
            }
        } else {
            let ch = source[i..].chars().next().unwrap();
            i += ch.len_utf8();
            if ch.is_whitespace() {
                if !prev_ws {
                    out.push(' ');
                    prev_ws = true;
                }
            } else {
                out.push(ch);
                prev_ws = false;
            }
        }
    }
    out
}

pub fn parse_file(repo_root: &Path, abs_path: &Path, rel_path: &str) -> Result<Option<ParsedFile>> {
    match parse_file_detailed(repo_root, abs_path, rel_path) {
        ParseOutcome::Parsed(pf) => Ok(Some(pf)),
        ParseOutcome::Skipped {
            reason: SkipReason::ReadError | SkipReason::GrammarLoad,
            detail,
            ..
        } => Err(anyhow::anyhow!(
            "{}",
            detail.unwrap_or_else(|| "parse failed".to_string())
        )),
        ParseOutcome::Skipped { .. } => Ok(None),
    }
}

pub fn parse_file_detailed(repo_root: &Path, abs_path: &Path, rel_path: &str) -> ParseOutcome {
    parse_file_detailed_with_cpp(repo_root, abs_path, rel_path, None)
}

pub fn parse_file_detailed_with_cpp(
    repo_root: &Path,
    abs_path: &Path,
    rel_path: &str,
    cpp_ctx: Option<&crate::cpp_prepass::CppRepoContext>,
) -> ParseOutcome {
    let ext = abs_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("");
    let mut language = Language::from_extension(ext);
    if language == Language::Unknown {
        match crate::script::language_of_file(abs_path) {
            Ok(of_first_line) => language = of_first_line,
            Err(e) => {
                return ParseOutcome::Skipped { reason: SkipReason::ReadError, language, detail: Some(e.to_string()) };
            }
        }
    }
    if language == Language::Unknown {
        return ParseOutcome::Skipped {
            reason: SkipReason::UnsupportedExtension,
            language,
            detail: None,
        };
    }

    let mut file = match fs::File::open(abs_path) {
        Ok(f) => f,
        Err(e) => {
            return ParseOutcome::Skipped {
                reason: SkipReason::ReadError,
                language,
                detail: Some(e.to_string()),
            };
        }
    };
    let meta = match file.metadata() {
        Ok(m) => m,
        Err(e) => {
            return ParseOutcome::Skipped {
                reason: SkipReason::ReadError,
                language,
                detail: Some(e.to_string()),
            };
        }
    };
    // Skip very large generated/minified files (>1.5 MB) before reading
    if meta.len() > 1_500_000 {
        return ParseOutcome::Skipped {
            reason: SkipReason::TooLarge,
            language,
            detail: Some(format!("{} bytes > 1500000", meta.len())),
        };
    }
    let file_size = meta.len() as i64;
    let (mtime, mtime_ns) = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| (d.as_secs() as i64, d.as_nanos() as i64))
        .unwrap_or((0, 0));
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    if let Err(e) = std::io::Read::read_to_end(&mut file, &mut bytes) {
        return ParseOutcome::Skipped {
            reason: SkipReason::ReadError,
            language,
            detail: Some(e.to_string()),
        };
    }
    parse_file_from_bytes_detailed(
        repo_root,
        language,
        ext,
        rel_path,
        bytes,
        mtime,
        mtime_ns,
        file_size,
        cpp_ctx,
    )
}

pub fn parse_file_with_bytes(
    repo_root: &Path,
    abs_path: &Path,
    rel_path: &str,
    bytes: Vec<u8>,
    mtime: i64,
    mtime_ns: i64,
) -> Result<Option<ParsedFile>> {
    match parse_file_with_bytes_detailed(repo_root, abs_path, rel_path, bytes, mtime, mtime_ns) {
        ParseOutcome::Parsed(pf) => Ok(Some(pf)),
        ParseOutcome::Skipped {
            reason: SkipReason::ReadError | SkipReason::GrammarLoad,
            detail,
            ..
        } => Err(anyhow::anyhow!(
            "{}",
            detail.unwrap_or_else(|| "parse failed".to_string())
        )),
        ParseOutcome::Skipped { .. } => Ok(None),
    }
}

pub fn parse_file_with_bytes_detailed(
    repo_root: &Path,
    abs_path: &Path,
    rel_path: &str,
    bytes: Vec<u8>,
    mtime: i64,
    mtime_ns: i64,
) -> ParseOutcome {
    parse_file_with_bytes_detailed_with_cpp(repo_root, abs_path, rel_path, bytes, mtime, mtime_ns, None)
}

pub fn parse_file_with_bytes_detailed_with_cpp(
    repo_root: &Path,
    abs_path: &Path,
    rel_path: &str,
    bytes: Vec<u8>,
    mtime: i64,
    mtime_ns: i64,
    cpp_ctx: Option<&crate::cpp_prepass::CppRepoContext>,
) -> ParseOutcome {
    let ext = abs_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("");
    let mut language = Language::from_extension(ext);
    if language == Language::Unknown && crate::script::may_be(rel_path) {
        language = crate::script::language(&bytes);
    }
    if language == Language::Unknown {
        return ParseOutcome::Skipped {
            reason: SkipReason::UnsupportedExtension,
            language,
            detail: None,
        };
    }
    if bytes.len() > 1_500_000 {
        return ParseOutcome::Skipped {
            reason: SkipReason::TooLarge,
            language,
            detail: Some(format!("{} bytes > 1500000", bytes.len())),
        };
    }
    let file_size = bytes.len() as i64;
    parse_file_from_bytes_detailed(
        repo_root,
        language,
        ext,
        rel_path,
        bytes,
        mtime,
        mtime_ns,
        file_size,
        cpp_ctx,
    )
}

/// Syntax that the Swift and Kotlin grammars cannot read, after which they lose the types around it.
/// Blanked like [`ts_blank_typeof_import_type_args`]: every byte stays where it was.
fn blank_unread_syntax(language: Language, src: &str) -> Option<String> {
    use memchr::memmem::find_iter;
    let b = src.as_bytes();
    let mut out: Option<Vec<u8>> = None;
    if language == Language::Swift {
        // A line of a `"""` text that goes on (`\\` at its end), in a file with Windows line ends.
        for at in find_iter(b, "\\\r\n") {
            out.get_or_insert_with(|| b.to_vec())[at..at + 2].copy_from_slice(b" \\");
        }
        // `done(.success(()))`
        for at in find_iter(b, "(())") {
            if at > 0 && (b[at - 1].is_ascii_alphanumeric() || b[at - 1] == b'_') {
                out.get_or_insert_with(|| b.to_vec())[at + 1..at + 3].fill(b' ');
            }
        }
        let word = "nonisolated(unsafe)";
        for at in find_iter(b, word) {
            out.get_or_insert_with(|| b.to_vec())[at..at + word.len()].fill(b' ');
        }
        // `for module in try plan.modules {`
        for at in find_iter(b, " in try ") {
            let line = src[..at].rfind('\n').map_or(0, |n| n + 1);
            if src[line..at].trim_start().starts_with("for ") {
                out.get_or_insert_with(|| b.to_vec())[at + 4..at + 7].fill(b' ');
            }
        }
    } else {
        // `class Text` / `internal actual constructor(..) : Base() {`, on a line of its own.
        for at in find_iter(b, "actual constructor(") {
            out.get_or_insert_with(|| b.to_vec())[at..at + "actual".len()].fill(b' ');
        }
        // `val load = suspend { .. }`
        let word = "suspend";
        for at in find_iter(b, word) {
            let before = src[..at].trim_end();
            if src[at + word.len()..].trim_start_matches([' ', '\t']).starts_with('{')
                && (before.ends_with(['=', '(', ',', '{', '>', ':']) || before.ends_with("return"))
            {
                out.get_or_insert_with(|| b.to_vec())[at..at + word.len()].fill(b' ');
            }
        }
        // A condition in a `when`: `is Text if ok(it) -> ..`, `else if ok(it) -> ..`. The condition
        // stays, as if the line were `ok(it) -> ..`.
        let word = " if ";
        for at in find_iter(b, word) {
            let line = src[..at].rfind('\n').map_or(0, |n| n + 1);
            let rest = src[at + word.len()..].lines().next().unwrap_or("");
            let start = line + src[line..].len() - src[line..].trim_start().len();
            let Some(before) = src.get(start..at) else { continue };
            if (before.starts_with("is ") || before == "else")
                && !before.contains("->")
                && rest.find("->").is_some_and(|arrow| !rest[..arrow].contains('{'))
            {
                out.get_or_insert_with(|| b.to_vec())[start..at + 3].fill(b' ');
            }
        }
        // `context(scope: Scope)` in front of a declaration or a function type (`f: context(Scope)
        // () -> Unit`), not a call `context(scope)`.
        let word = "context(";
        for at in find_iter(b, word) {
            let from = at + word.len();
            let line = src[..at].rfind('\n').map_or(0, |n| n + 1);
            let before = src[line..at].trim_end();
            let in_type = before.ends_with([':', '(']) || before.ends_with("suspend");
            if !in_type && !before.is_empty() {
                continue;
            }
            let mut depth = 1;
            let Some(len) = b[from..].iter().position(|c| {
                depth += (*c == b'(') as i32 - (*c == b')') as i32;
                depth == 0
            }) else {
                continue;
            };
            let params = &src[from..from + len];
            let after = src[from + len + 1..].trim_start();
            let next = after.split(|c: char| !c.is_ascii_lowercase()).next().unwrap_or("");
            let typed = params.trim_start().starts_with(|c: char| c.is_uppercase());
            let declares = after.starts_with('@')
                || matches!(
                    next,
                    "fun" | "val" | "var" | "public" | "internal" | "private" | "protected" | "override" | "suspend"
                        | "inline" | "operator" | "infix" | "abstract" | "open" | "final" | "actual" | "expect" | "tailrec"
                );
            if in_type && typed && after.starts_with(|c: char| c == '(' || c.is_uppercase())
                || declares && (typed || params.contains(':'))
            {
                for byte in &mut out.get_or_insert_with(|| b.to_vec())[at..=from + len] {
                    if !matches!(*byte, b'\n' | b'\r') {
                        *byte = b' ';
                    }
                }
            }
        }
    }
    out.and_then(|o| String::from_utf8(o).ok())
}

/// A Qt translation (`bitcoin_de.ts`): XML with the extension of TypeScript. Parsing one gives
/// nothing but syntax errors, and bitcoin has 13 MB of them.
fn is_qt_translation(source: &str) -> bool {
    let mut rest = source.trim_start_matches('\u{feff}').trim_start();
    for (open, close) in [("<?xml", "?>"), ("<!DOCTYPE TS", ">")] {
        if rest.starts_with(open) {
            let Some(end) = rest.find(close) else { return false };
            rest = rest[end + close.len()..].trim_start();
        }
    }
    let root = rest.strip_prefix("<TS").filter(|r| r.starts_with(|c: char| c.is_ascii_whitespace())).and_then(|r| r.split('>').next());
    root.is_some_and(|attributes| attributes.contains("version=\"")) && rest.trim_end().ends_with("</TS>")
}

/// tree-sitter-typescript cannot read `typeof import('x')` as a type argument: it parses
/// `importOriginal<typeof import('x')>()` as comparisons and the empty `()` then breaks the parse of
/// the rest of the file (every later declaration is lost). Blank those type-argument lists before
/// parsing, keeping byte length and newlines so node positions still index the original source.
/// Only lists that start with `typeof import(`, follow an identifier and are followed by `(` (a
/// generic call) are blanked. `None` when nothing changes.
fn ts_blank_typeof_import_type_args(src: &str) -> Option<String> {
    const PAT: &str = "<typeof import(";
    if !src.contains(PAT) {
        return None;
    }
    let b = src.as_bytes();
    let mut out: Option<Vec<u8>> = None;
    let mut from = 0usize;
    while let Some(off) = src[from..].find(PAT) {
        let start = from + off;
        from = start + 1;
        if start == 0 || !(b[start - 1].is_ascii_alphanumeric() || matches!(b[start - 1], b'_' | b'$')) {
            continue;
        }
        let (mut angle, mut nest, mut quote, mut end) = (0i32, 0i32, None::<u8>, None);
        let mut j = start;
        while j < b.len() && j - start < 2000 {
            let c = b[j];
            if let Some(q) = quote {
                if c == b'\\' {
                    j += 2;
                    continue;
                }
                if c == q {
                    quote = None;
                }
                j += 1;
                continue;
            }
            match c {
                b'\'' | b'"' | b'`' => quote = Some(c),
                b'(' | b'[' | b'{' => nest += 1,
                b')' | b']' | b'}' => {
                    nest -= 1;
                    if nest < 0 {
                        break;
                    }
                }
                b'<' if nest == 0 => angle += 1,
                b'>' if nest == 0 && b[j - 1] != b'=' => {
                    angle -= 1;
                    if angle == 0 {
                        end = Some(j);
                        break;
                    }
                }
                b';' => break,
                _ => {}
            }
            j += 1;
        }
        let Some(end) = end else { continue };
        let next = b[end + 1..].iter().find(|c| !c.is_ascii_whitespace());
        if next != Some(&b'(') {
            continue;
        }
        let o = out.get_or_insert_with(|| b.to_vec());
        for byte in &mut o[start..=end] {
            if !matches!(*byte, b'\n' | b'\r') {
                *byte = b' ';
            }
        }
        from = end + 1;
    }
    out.map(|o| String::from_utf8(o).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
}

/// Most tree-sitter progress reports (one per 100 parser steps) a file of `len` bytes may cause.
/// 21,800 real files needed at most 6 steps per byte; this allows 50 per byte plus 200,000. Broken
/// input can send error recovery far past that (a 4 KB Kotlin file: 54 million steps, minutes).
/// Counts steps, not time, so every run and machine skips the same files.
fn parse_step_limit(len: usize) -> usize {
    2_000 + len / 2
}

/// Tree-sitter parse of `text` that gives up at `parse_step_limit`.
fn parse_limited(parser: &mut Parser, text: &(impl AsRef<[u8]> + ?Sized)) -> std::result::Result<tree_sitter::Tree, SkipReason> {
    let text = text.as_ref();
    parse_within(parser, text, None, parse_step_limit(text.len()))
}

fn parse_within(
    parser: &mut Parser,
    bytes: &[u8],
    old: Option<&tree_sitter::Tree>,
    limit: usize,
) -> std::result::Result<tree_sitter::Tree, SkipReason> {
    let mut reports = 0usize;
    let mut on_progress = |_: &tree_sitter::ParseState| {
        reports += 1;
        if reports > limit {
            std::ops::ControlFlow::Break(())
        } else {
            std::ops::ControlFlow::Continue(())
        }
    };
    let tree = parser.parse_with_options(
        &mut |i, _| bytes.get(i..).unwrap_or(&[]),
        old,
        Some(tree_sitter::ParseOptions::new().progress_callback(&mut on_progress)),
    );
    match tree {
        Some(t) => Ok(t),
        None => {
            // A stopped parse would otherwise resume on the next file.
            parser.reset();
            Err(if reports > limit { SkipReason::ParseLimit } else { SkipReason::ParseFailed })
        }
    }
}

/// Parses only these parts of the text (all of it if there are none). Every byte keeps its place.
/// `lines`: where each line starts. `old`: the tree of the text before a change, with its edits.
fn parse_parts(
    parser: &mut Parser,
    text: &[u8],
    lines: &[usize],
    parts: &[std::ops::Range<usize>],
    old: Option<&tree_sitter::Tree>,
) -> Option<tree_sitter::Tree> {
    let point = |at: usize| {
        let line = lines.partition_point(|start| *start <= at) - 1;
        tree_sitter::Point::new(line, at - lines[line])
    };
    let ranges: Vec<tree_sitter::Range> = parts
        .iter()
        .map(|part| tree_sitter::Range {
            start_byte: part.start,
            end_byte: part.end,
            start_point: point(part.start),
            end_point: point(part.end),
        })
        .collect();
    parser.set_included_ranges(&ranges).ok()?;
    let tree = parse_within(parser, text, old, parse_step_limit(text.len()));
    parser.set_included_ranges(&[]).ok()?;
    tree.ok()
}

/// A JS file that is read for a question. The next questions often ask for the same one.
pub(crate) struct JsFile {
    pub path: std::path::PathBuf,
    source: String,
    language: Language,
    tree: Option<Option<tree_sitter::Tree>>,
}

impl JsFile {
    pub(crate) fn read(path: std::path::PathBuf) -> Self {
        let language = match Language::from_extension(path.extension().and_then(|ext| ext.to_str()).unwrap_or("")) {
            Language::Unknown => crate::script::language_of_file(&path).unwrap_or(Language::Unknown),
            language => language,
        };
        let source = if language.is_js() { fs::read(&path).unwrap_or_default() } else { Vec::new() };
        JsFile { path, source: String::from_utf8_lossy(&source).into_owned(), language, tree: None }
    }

    fn parse(source: &str, language: Language) -> Option<tree_sitter::Tree> {
        let mut parser = Parser::new();
        parser.set_language(&ts_language(language)?).ok()?;
        parse_limited(&mut parser, source).ok()
    }

    /// The function with a name that starts on a line: `handler: () => 1`, `handler () {}`, `const handler = () => 1`.
    pub(crate) fn function_at(&mut self, line: usize) -> Option<crate::model::InnerFunction> {
        let text = self.source.lines().nth(line.checked_sub(1)?)?;
        // Only then the file is parsed.
        if !(text.contains("=>") || text.contains("function") || text.contains('(') && text.trim_end().ends_with(['{', '(', ',', '}'])) {
            return None;
        }
        let tree = self.tree.get_or_insert_with(|| Self::parse(&self.source, self.language)).as_ref()?;
        js_function_at(tree, &self.source, line)
    }

    /// `(first line of the decorators, line of the declaration)` of the classes and methods that start below their
    /// decorators: `@Injectable() export class A {}`, `@Get() all() {}`.
    pub(crate) fn decorated_lines(&mut self) -> Vec<(usize, usize)> {
        let mut found = Vec::new();
        if !self.source.lines().any(|text| text.trim_start().starts_with('@')) {
            return found;
        }
        let tree = self.tree.get_or_insert_with(|| Self::parse(&self.source, self.language));
        let mut nodes: Vec<Node> = tree.iter().map(|tree| tree.root_node()).collect();
        while let Some(node) = nodes.pop() {
            let mut cursor = node.walk();
            let mut first = None;
            for child in node.named_children(&mut cursor) {
                match child.kind() {
                    "decorator" => first = first.or(Some(child.start_position().row + 1)),
                    "comment" => {}
                    kind => {
                        let line = child.start_position().row + 1;
                        let is_declaration = kind.ends_with("class_declaration") || kind.starts_with("method") || kind.ends_with("method_signature");
                        found.extend(first.take().filter(|first| is_declaration && *first < line).map(|first| (first, line)));
                    }
                }
                nodes.push(child);
            }
        }
        found
    }
}

fn js_function_at(tree: &tree_sitter::Tree, source: &str, line: usize) -> Option<crate::model::InnerFunction> {
    let row = line.checked_sub(1)?;
    let mut nodes = vec![tree.root_node()];
    while let Some(node) = nodes.pop() {
        if node.start_position().row > row || node.end_position().row < row {
            continue;
        }
        let (name, function) = match node.kind() {
            "pair" => ("key", node.child_by_field_name("value")),
            "variable_declarator" => ("name", node.child_by_field_name("value")),
            "assignment_expression" => ("left", node.child_by_field_name("right")),
            "method_definition" | "function_declaration" | "generator_function_declaration" => ("name", Some(node)),
            _ => ("", None),
        };
        let is_function = |node: &Node| node.child_by_field_name("body").is_some() && !node.kind().starts_with("class");
        let name = node.child_by_field_name(name).filter(|name| name.start_position().row == row);
        if let (Some(name), Some(function)) = (name, function.filter(is_function)) {
            return Some(crate::model::InnerFunction {
                name: source.get(name.byte_range())?.to_string(),
                start_line: line,
                end_line: function.end_position().row + 1,
            });
        }
        let mut cursor = node.walk();
        let inner: Vec<Node> = node.named_children(&mut cursor).collect();
        nodes.extend(inner.into_iter().rev());
    }
    None
}

#[test]
fn decorators_before_a_declaration_have_lines_of_their_own() {
    let source = "@A()\nclass Plain {}\n@B({\n  of: [Plain]\n})\n// why\n@C\nexport class Page {\n  @D() x = 1;\n  @E()\n  @F()\n  go() {}\n  @G() stay() {}\n  @H()\n  y = 2;\n}\nexport class Bare {}\n";
    let mut file = JsFile { path: std::path::PathBuf::new(), source: source.to_string(), language: Language::TypeScript, tree: None };
    let mut found = file.decorated_lines();
    found.sort();
    // `Plain` and `y` have theirs inside, `stay` on its line.
    assert_eq!(found, [(3, 8), (10, 12)]);
}

#[test]
fn a_js_function_with_a_name_starts_on_its_line() {
    let source = "test('a', () => {\n  const own = (x) => {\n    x()\n  }\n  app.get({\n    url: '/', handler: function (q) {\n      q()\n    },\n    log () { own() },\n    other: own(() => 1)\n  })\n})\n";
    let mut file = JsFile { path: std::path::PathBuf::new(), source: source.to_string(), language: Language::JavaScript, tree: None };
    let mut at = |line| file.function_at(line).map(|f| (f.name, f.start_line, f.end_line));
    assert_eq!(at(2), Some(("own".to_string(), 2, 4)));
    assert_eq!(at(6), Some(("handler".to_string(), 6, 8)));
    assert_eq!(at(9), Some(("log".to_string(), 9, 9)));
    for line in [1, 3, 5, 7, 10, 40] {
        assert_eq!(at(line), None, "{line}");
    }
}

#[test]
fn a_parse_past_its_limit_stops_and_leaves_the_parser_usable() {
    let text = "fn f(x: i32) -> i32 { g(x) }\n".repeat(200);
    let mut parser = Parser::new();
    parser.set_language(&ts_language(Language::Rust).unwrap()).unwrap();
    assert_eq!(parse_within(&mut parser, text.as_bytes(), None, 3).err(), Some(SkipReason::ParseLimit));
    let tree = parse_limited(&mut parser, &text).unwrap();
    assert!(!tree.root_node().has_error());
    assert_eq!(tree.root_node().named_child_count(), 200);
}

thread_local! {
    static IN_FILE_PARSE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Run `f` for one file and return its panic message instead of unwinding, so one bad file never
/// costs the whole index. The caller reports the skipped file, so the default panic print is off.
fn catch_file_panic<T>(f: impl FnOnce() -> T) -> std::result::Result<T, String> {
    static HOOK: std::sync::Once = std::sync::Once::new();
    HOOK.call_once(|| {
        let default = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if !IN_FILE_PARSE.with(|c| c.get()) {
                default(info);
            }
        }));
    });
    let outer = IN_FILE_PARSE.with(|c| c.replace(true));
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    IN_FILE_PARSE.with(|c| c.set(outer));
    res.map_err(|e| {
        e.downcast_ref::<String>()
            .cloned()
            .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()))
            .unwrap_or_else(|| "panic".to_string())
    })
}

#[allow(clippy::too_many_arguments)]
fn parse_file_from_bytes_detailed(
    repo_root: &Path,
    language: Language,
    ext: &str,
    rel_path: &str,
    bytes: Vec<u8>,
    mtime: i64,
    mtime_ns: i64,
    file_size: i64,
    cpp_ctx: Option<&crate::cpp_prepass::CppRepoContext>,
) -> ParseOutcome {
    catch_file_panic(|| {
        parse_file_from_bytes_inner(
            repo_root, language, ext, rel_path, bytes, mtime, mtime_ns, file_size, cpp_ctx,
        )
    })
    .unwrap_or_else(|msg| ParseOutcome::Skipped {
        reason: SkipReason::ParseCrashed,
        language,
        detail: Some(msg),
    })
}

#[allow(clippy::too_many_arguments)]
fn parse_file_from_bytes_inner(
    repo_root: &Path,
    mut language: Language,
    ext: &str,
    rel_path: &str,
    bytes: Vec<u8>,
    mtime: i64,
    mtime_ns: i64,
    file_size: i64,
    cpp_ctx: Option<&crate::cpp_prepass::CppRepoContext>,
) -> ParseOutcome {
    if bytes.len() > 1_500_000 {
        return ParseOutcome::Skipped {
            reason: SkipReason::TooLarge,
            language,
            detail: Some(format!("{} bytes > 1500000", bytes.len())),
        };
    }
    let source = match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
    };
    if ext.eq_ignore_ascii_case("h") {
        let repo_prefers_cpp = cpp_ctx.map(|c| c.repo_prefers_cpp).unwrap_or(false);
        language = crate::cpp_prepass::detect_header_language(&source, repo_prefers_cpp);
    }
    let hash = blake3::hash(source.as_bytes()).to_hex().to_string();
    let is_test = detect_is_test(rel_path);

    let _ = repo_root; // kept for future per-repo config hooks

    if language == Language::TypeScript && is_qt_translation(&source) {
        return ParseOutcome::Parsed(ParsedFile {
            rel_path: rel_path.to_string(),
            language,
            hash,
            mtime,
            mtime_ns,
            file_size,
            line_count: source.lines().count().max(1),
            is_test,
            is_es_module: false,
            symbols: Vec::new(),
            imports: Vec::new(),
            calls: Vec::new(),
            local_bindings: Vec::new(),
            field_types: Vec::new(),
            literals: Vec::new(),
            file_fts_text: build_file_fts_text(&source, is_test),
            has_parse_error: false,
            swift_params: Vec::new(),
            extension_bases: Vec::new(),
        });
    }
    match language {
        Language::Markdown => {
            let line_count = source.lines().count().max(1);
            let mut pf = parse_markdown(rel_path, &source, hash, mtime, line_count, is_test);
            pf.mtime_ns = mtime_ns;
            pf.file_size = file_size;
            return ParseOutcome::Parsed(pf);
        }
        Language::PowerShell => {
            let line_count = source.lines().count().max(1);
            let mut pf = parse_powershell(rel_path, &source, hash, mtime, line_count, is_test);
            pf.mtime_ns = mtime_ns;
            pf.file_size = file_size;
            return ParseOutcome::Parsed(pf);
        }
        Language::Shell => {
            let line_count = source.lines().count().max(1);
            let mut pf = parse_shell(rel_path, &source, hash, mtime, line_count, is_test);
            pf.mtime_ns = mtime_ns;
            pf.file_size = file_size;
            return ParseOutcome::Parsed(pf);
        }
        Language::Sql => {
            let line_count = source.lines().count().max(1);
            let mut pf = parse_sql(rel_path, &source, hash, mtime, line_count, is_test);
            pf.mtime_ns = mtime_ns;
            pf.file_size = file_size;
            return ParseOutcome::Parsed(pf);
        }
        _ => {}
    }

    let lines: Vec<&str> = source.lines().collect();
    let line_count = lines.len().max(1);

    enum PoolParse {
        Tree(tree_sitter::Tree, Vec<crate::broken_files::Broken>, &'static LangTables),
        Unsupported,
        GrammarError(String),
        Failed(SkipReason),
    }

    let mut has_parse_error = false;
    let pool_res = TS_PARSER_POOL.with(|pool_cell| -> PoolParse {
        let mut pool = pool_cell.borrow_mut();
        let entry = pool.entry(language).or_insert_with(|| {
            let Some(ts_lang) = ts_language(language) else {
                return Err(String::new());
            };
            let mut p = Parser::new();
            if let Err(e) = p.set_language(&ts_lang) {
                let msg = e.to_string();
                warn_grammar_failure_once(language, &msg);
                return Err(msg);
            }
            let ids = LangTables::for_language(language, &ts_lang);
            Ok((p, ids))
        });
        let (parser, ids) = match entry {
            Ok(pair) => pair,
            Err(msg) if msg.is_empty() => return PoolParse::Unsupported,
            Err(msg) => return PoolParse::GrammarError(msg.clone()),
        };
        let timed = crate::timings_active();
        let t_parse = if timed { Some(std::time::Instant::now()) } else { None };
        let mut broken = Vec::new();
        let parsed = match language {
            Language::TypeScript | Language::Tsx => {
                match ts_blank_typeof_import_type_args(&source) {
                    Some(blanked) => parse_limited(parser, &blanked),
                    None => parse_limited(parser, &source),
                }
            }
            Language::Swift | Language::Kotlin => {
                let blanked = blank_unread_syntax(language, &source);
                let mut text = blanked.map_or(std::borrow::Cow::Borrowed(source.as_str()), std::borrow::Cow::Owned);
                // The Kotlin scanner skips an annotation until the next whitespace without checking
                // for the end of the file, so `@Foo` as the last text never ends.
                if language == Language::Kotlin && !text.ends_with('\n') {
                    text.to_mut().push('\n');
                }
                parse_limited(parser, &*text).and_then(|tree| {
                    has_parse_error = tree.root_node().has_error();
                    let annotations = if has_parse_error || language == Language::Swift {
                        Vec::new()
                    } else {
                        crate::broken_files::misread_annotations(&text, &tree)
                    };
                    if !has_parse_error && annotations.is_empty() {
                        return Ok(tree);
                    }
                    let starts: Vec<usize> =
                        std::iter::once(0).chain(text.match_indices('\n').map(|(at, _)| at + 1)).collect();
                    let mut parse = |text: &[u8], parts: &[std::ops::Range<usize>], old: Option<&tree_sitter::Tree>| {
                        parse_parts(parser, text, &starts, parts, old)
                    };
                    let apart = if has_parse_error {
                        crate::broken_files::read_apart(language == Language::Swift, &text, tree, &mut parse)
                    } else {
                        crate::broken_files::read_without(&text, tree, annotations, &mut parse)
                    };
                    match apart {
                        Some((rest, found)) => {
                            broken = found;
                            Ok(rest)
                        }
                        None => parse_limited(parser, &*text),
                    }
                })
            }
            Language::C | Language::Cpp => match cpp_ctx
                .and_then(|c| crate::cpp_prepass::blank_noop_macros(&source, c))
            {
                Some(blanked) => parse_limited(parser, &blanked),
                None => parse_limited(parser, &source),
            },
            _ => parse_limited(parser, &source),
        };
        if let Some(tp) = t_parse {
            crate::PARSE_CPU_NS.fetch_add(
                tp.elapsed().as_nanos() as u64,
                std::sync::atomic::Ordering::Relaxed,
            );
        }
        match parsed {
            Ok(t) => PoolParse::Tree(t, broken, *ids),
            Err(reason) => PoolParse::Failed(reason),
        }
    });
    let (tree, broken, ids) = match pool_res {
        PoolParse::Tree(t, broken, ids) => (t, broken, ids),
        PoolParse::Unsupported => {
            return ParseOutcome::Skipped {
                reason: SkipReason::UnsupportedExtension,
                language,
                detail: None,
            };
        }
        PoolParse::GrammarError(msg) => {
            return ParseOutcome::Skipped {
                reason: SkipReason::GrammarLoad,
                language,
                detail: Some(msg),
            };
        }
        PoolParse::Failed(reason) => {
            return ParseOutcome::Skipped {
                reason,
                language,
                detail: Some(match reason {
                    SkipReason::ParseLimit => "too many parser steps".to_string(),
                    _ => "tree-sitter returned None".to_string(),
                }),
            };
        }
    };
    has_parse_error |= tree.root_node().has_error();

    let mut ctx = ExtractCtx {
        source: &source,
        lines,
        language,
        ids,
        file_is_test: is_test,
        in_test_depth: 0,
        in_type_checking_depth: 0,
        in_ambient_depth: 0,
        in_ts_type_depth: 0,
        ts_decorated_class_depth: 0,
        in_anon_class_depth: 0,
        java_anon_types: Vec::new(),
        loaded_imports: Vec::new(),
        java_locals: Vec::new(),
        cpp_template_params: Vec::new(),
        java_type_vars: Vec::new(),
        cpp_objects: FastMap::default(),
        binding_lines: FastMap::default(),
        same_type_lines: Vec::new(),
        kotlin_its: FastSet::default(),
        untyped_locals: Vec::new(),
        cpp_plain_globals: Default::default(),
        in_interface_depth: 0,
        symbols: Vec::new(),
        imports: Vec::new(),
        calls: Vec::new(),
        local_bindings: Vec::new(),
        local_binding_index: FastMap::default(),
        field_types: Vec::new(),
        literals: Vec::new(),
        scope_stack: Vec::new(),
        scope_is_namespace: Vec::new(),
        active_fn_stack: Vec::new(),
        fn_nodes: Vec::new(),
        fn_scopes: Vec::new(),
        seen_fns: Default::default(),
        repeated_fns: Default::default(),
        inner_fns: Vec::new(),
        js_untyped: Vec::new(),
        js_members: Default::default(),
        macro_depth: 0,
        ruby_locals: FastMap::default(),
        ruby_loose: Vec::new(),
        ruby_lets: FastSet::default(),
        rust_inline_mods: FastSet::default(),
        seen_type_refs: FastSet::default(),
        local_reexports: FastSet::default(),
        ts_value_idents: FastSet::default(),
        ts_decorated_param_types: FastSet::default(),
        local_fn_lines: FastMap::default(),
        js_entries: FastSet::default(),
        js_prototypes: FastMap::default(),
        nested_spans: Vec::new(),
        cs_mock_types: HashMap::new(),
        cs_type_aliases: HashMap::new(),
        cs_mock_lambdas: Vec::new(),
        returned_idents: FastSet::default(),
        py_inner: FastSet::default(),
        returned: FastMap::default(),
        local_obj_return_idents: FastMap::default(),
        js_given: Default::default(),
        ts_members: Vec::new(),
        ts_method_last_idx: FastMap::default(),
        ts_class_body_methods: std::cell::RefCell::new(FastMap::default()),
        ancestors: Vec::with_capacity(64),
        sibling_arena: Vec::with_capacity(if matches!(
            language,
            Language::Rust | Language::TypeScript | Language::Tsx
        ) {
            128
        } else {
            0
        }),
        swift_params: Vec::new(),
        extension_bases: Vec::new(),
        broken: FastMap::default(),
    };

    let t_walk = if crate::timings_active() {
        Some(std::time::Instant::now())
    } else {
        None
    };
    for part in &broken {
        ctx.broken.entry(part.host(tree.root_node()).id()).or_default().extend(part.nodes());
    }
    walk_node(tree.root_node(), &mut ctx);
    let is_es_module = matches!(
        language,
        Language::TypeScript | Language::Tsx | Language::JavaScript
    ) && ts_file_is_es_module(tree.root_node(), rel_path, &ctx);
    if let Some(tw) = t_walk {
        crate::WALK_CPU_NS.fetch_add(
            tw.elapsed().as_nanos() as u64,
            std::sync::atomic::Ordering::Relaxed,
        );
    }

    // Promote `@nested ` closures that escape via their owner's `return` expression or
    // `Object.defineProperty`/`Object.defineProperties` to `@escaping ` so they remain reachable
    // via import/member tiers (never global tiers) without violating strict lexical isolation of
    // non-escaping `@nested ` locals.
    if !ctx.returned_idents.is_empty() {
        let is_python = ctx.language == Language::Python;
        for s in &mut ctx.symbols {
            let rest = s.signature.strip_prefix("@nested ");
            if let Some(rest) = rest.or((is_python && s.kind == SymbolKind::Function).then_some(s.signature.as_str())) {
                if let Some((owner_q, _)) = s.qualified_name.rsplit_once_cc() {
                    if ctx.returned_idents.contains(&(owner_q.to_string(), s.name.clone())) {
                        s.signature = format!("@escaping {}", rest);
                    }
                }
            }
        }
    }

    // Disambiguate any `@nested ` / `@escaping ` symbol whose `qualified_name` collides with a
    // non-nested symbol in the same file (e.g., an object-literal `method_definition` with the
    // same name defined later in the same owner, like `createTranslationApiResolver::resolve`),
    // and any `@nested ` one that collides with an `@escaping ` one.
    if !ctx.nested_spans.is_empty() {
        let mut non_nested_qnames: std::collections::HashSet<String> = ctx
            .symbols
            .iter()
            .filter(|s| !crate::model::is_nested_sig(&s.signature))
            .map(|s| s.qualified_name.clone())
            .collect();
        let given_qnames: FastSet<String> =
            ctx.symbols.iter().filter(|s| s.signature.starts_with("@escaping ")).map(|s| s.qualified_name.clone()).collect();
        if !non_nested_qnames.is_empty() || !given_qnames.is_empty() {
            let mut all_qnames: std::collections::HashSet<String> = ctx
                .symbols
                .iter()
                .map(|s| s.qualified_name.clone())
                .collect();
            for span in &ctx.nested_spans {
                let Some(sym) = ctx.symbols.get(span.sym_idx) else {
                    continue;
                };
                if !crate::model::is_nested_sig(&sym.signature) {
                    continue;
                }
                let old_q = sym.qualified_name.clone();
                let is_of_given = || sym.signature.starts_with("@nested ") && given_qnames.contains(&old_q);
                if !non_nested_qnames.contains(&old_q) && !is_of_given() {
                    continue;
                }
                let start_line = sym.start_line;
                let mut new_q = format!("{}#L{}", old_q, start_line);
                let mut suffix = 2usize;
                while all_qnames.contains(&new_q) {
                    new_q = format!("{}#L{}_{}", old_q, start_line, suffix);
                    suffix += 1;
                }
                all_qnames.insert(new_q.clone());
                let old_prefix = format!("{}::", old_q);
                let new_prefix = format!("{}::", new_q);

                ctx.symbols[span.sym_idx].qualified_name = new_q.clone();
                let sym_end = span.sym_end.min(ctx.symbols.len());
                for s in &mut ctx.symbols[(span.sym_idx + 1)..sym_end] {
                    if let Some(rest) = s.qualified_name.strip_prefix(&old_prefix) {
                        let updated = format!("{}{}", new_prefix, rest);
                        if !crate::model::is_nested_sig(&s.signature) {
                            non_nested_qnames.insert(updated.clone());
                        }
                        all_qnames.insert(updated.clone());
                        s.qualified_name = updated;
                    }
                }
                let call_end = span.call_end.min(ctx.calls.len());
                for c in &mut ctx.calls[span.call_start..call_end] {
                    if c.caller_qualified_name == old_q {
                        c.caller_qualified_name = new_q.clone();
                    } else if let Some(rest) = c.caller_qualified_name.strip_prefix(&old_prefix) {
                        c.caller_qualified_name = format!("{}{}", new_prefix, rest);
                    }
                }
                let bind_end = span.bind_end.min(ctx.local_bindings.len());
                for b in &mut ctx.local_bindings[span.bind_start..bind_end] {
                    if b.0 == old_q {
                        b.0 = new_q.clone();
                    } else if let Some(rest) = b.0.strip_prefix(&old_prefix) {
                        b.0 = format!("{}{}", new_prefix, rest);
                    }
                }
                let old_fn_tag = format!("@fn:{}", old_q);
                let new_fn_tag = format!("@fn:{}", new_q);
                let old_fn_prefix = format!("@fn:{}::", old_q);
                let new_fn_prefix = format!("@fn:{}::", new_q);
                for b in &mut ctx.local_bindings {
                    if b.2.starts_with(NEXT_BINDING) && b.2.contains(&old_fn_tag) {
                        let rename = |part: &str| match part.split_once(':') {
                            Some((lines, ty)) if ty == old_fn_tag => format!("{NEXT_BINDING}{lines}:{new_fn_tag}"),
                            Some((lines, ty)) => match ty.strip_prefix(&old_fn_prefix) {
                                Some(rest) => format!("{NEXT_BINDING}{lines}:{new_fn_prefix}{rest}"),
                                None => format!("{NEXT_BINDING}{part}"),
                            },
                            None => format!("{NEXT_BINDING}{part}"),
                        };
                        b.2 = b.2.split(NEXT_BINDING).skip(1).map(rename).collect();
                    } else if b.2 == old_fn_tag {
                        b.2 = new_fn_tag.clone();
                    } else if let Some(rest) = b.2.strip_prefix(&old_fn_prefix) {
                        b.2 = format!("{}{}", new_fn_prefix, rest);
                    }
                }
            }
        }
    }

    // Apply bottom-of-file `export { Foo, Bar };` re-exports to top-level TS/JS symbols
    if !ctx.local_reexports.is_empty() {
        for s in &mut ctx.symbols {
            if !s.qualified_name.contains("::") && ctx.local_reexports.contains(s.name.as_str()) {
                s.exported = true;
            }
        }
        // `import X from './X'; export { X }` (or `import { X } ...; export { X }`): a barrel that
        // re-exports an imported binding. Record it like `export { default as X } from './X'` so
        // barrel resolution follows it to the declaration.
        let top_names: FastSet<&str> = ctx
            .symbols
            .iter()
            .filter(|s| !s.qualified_name.contains("::"))
            .map(|s| s.name.as_str())
            .collect();
        let mut extra: Vec<ParsedImport> = Vec::new();
        for imp in &ctx.imports {
            let Some(iname) = imp.imported_name.as_deref() else {
                continue;
            };
            if iname.starts_with("__reexport__") || iname == "*" || imp.raw_module.starts_with("@lazy:") {
                continue;
            }
            let local = imp.alias.as_deref().unwrap_or(iname);
            if ctx.local_reexports.contains(local) && !top_names.contains(local) {
                extra.push(ParsedImport {
                    raw_module: imp.raw_module.clone(),
                    imported_name: Some(format!("__reexport__:{}", iname)),
                    alias: Some(local.to_string()),
                    line: imp.line,
                });
            }
        }
        ctx.imports.extend(extra);
    }

    // TypeScript import elision: an `import { Foo } from './bar'` whose local binding is NEVER
    // referenced in any runtime value position (and not a constructor/member type of a decorated
    // class under `emitDecoratorMetadata`) is erased by `tsc` at compile time — tag as `@type_only:`
    // so `import_bindings` still resolves types while `cycles` excludes compile-time-only edges.
    if matches!(language, Language::TypeScript | Language::Tsx) {
        for imp in &mut ctx.imports {
            if imp.raw_module.starts_with("@type_only:") || imp.raw_module.starts_with("@lazy:") {
                continue;
            }
            let Some(ref iname) = imp.imported_name else {
                continue;
            };
            if iname.starts_with("__reexport__") {
                continue;
            }
            let local_name = imp.alias.as_deref().unwrap_or(iname.as_str());
            if local_name.is_empty() || local_name == "*" {
                continue;
            }
            if !ctx.ts_value_idents.contains(local_name)
                && !ctx.ts_decorated_param_types.contains(local_name)
            {
                imp.raw_module = format!("@type_only:{}", imp.raw_module);
            }
        }
    }

    let lets = std::mem::take(&mut ctx.ruby_lets);
    let loose = std::mem::take(&mut ctx.ruby_loose);
    ctx.calls.extend(loose.into_iter().filter(|call| !lets.contains(call.callee_name.as_str())));

    let mods = std::mem::take(&mut ctx.rust_inline_mods);
    if !mods.is_empty() {
        let is_other = |i: &&ParsedImport| i.raw_module != "self" || i.imported_name.as_deref() != Some("__rust_mod__");
        let others = ctx.imports.iter().filter(is_other);
        let imported: FastSet<&str> = others.filter_map(|i| i.alias.as_deref().or(i.imported_name.as_deref())).collect();
        for call in &mut ctx.calls {
            let Some(on) = call.receiver.as_deref().filter(|on| is_rust_module_path(on)) else { continue };
            let first = on.split("::").find(|name| *name != "self").unwrap_or("");
            if mods.contains(first) && !imported.contains(first) {
                call.receiver = Some("self::".to_string());
            }
        }
    }

    // Swift: a call in a type body outside any function sits in a property (an initializer, a
    // computed getter, a wrapper attribute): that property is its caller, not the type, so
    // `static var hidden: Help { Help(visibility: .hidden) }` is a caller of `Help`.
    if language == Language::Swift {
        let props: Vec<(&str, &str, usize, usize)> = ctx
            .symbols
            .iter()
            .filter(|s| s.kind == SymbolKind::Property)
            .filter_map(|s| {
                let (owner, _) = s.qualified_name.rsplit_once_cc()?;
                Some((s.qualified_name.as_str(), owner, s.start_line, s.end_line))
            })
            .collect();
        if !props.is_empty() {
            for c in &mut ctx.calls {
                if let Some(p) = props.iter().find(|p| {
                    p.1 == c.caller_qualified_name && p.2 <= c.line && c.line <= p.3
                }) {
                    c.caller_qualified_name = p.0.to_string();
                }
            }
        }
    }

    ctx.share_outer_locals();
    ctx.bind_js_members();

    // A function or class hides something only where a variable or another function or class has its name too.
    if ctx.local_binding_index.contains_key(CPP_LOOSE_BLOCK) && (language.is_js() || language == Language::Ruby) {
        let is_symbol = |part: &str| part.split_once(':').is_some_and(|(_, ty)| ty == BLOCK_SYMBOL);
        let (mut seen, mut twice) = (crate::model::FastSet::default(), crate::model::FastSet::default());
        let is_named = |kind: SymbolKind| matches!(kind, SymbolKind::Function | SymbolKind::Class | SymbolKind::Interface | SymbolKind::Enum | SymbolKind::TypeAlias);
        for symbol in ctx.symbols.iter().filter(|symbol| is_named(symbol.kind)) {
            if !seen.insert(symbol.name.as_str()) {
                twice.insert(symbol.name.as_str());
            }
        }
        ctx.local_bindings.retain(|(scope, name, types)| {
            scope != CPP_LOOSE_BLOCK || twice.contains(name.as_str()) || !types.split(NEXT_BINDING).skip(1).all(is_symbol)
        });
    }

    if !ctx.loaded_imports.is_empty() {
        add_loaded_imports(std::mem::take(&mut ctx.loaded_imports), &ctx.symbols, &mut ctx.imports);
    }

    let mut returned: Vec<(String, String)> = ctx.returned.drain().filter_map(|(function, ty)| Some((function, ty?))).collect();
    returned.sort_unstable();
    ctx.field_types.extend(returned.into_iter().map(|(function, ty)| {
        let (owner, name) = function.rsplit_once_cc().unwrap_or(("", &function));
        (owner.to_string(), format!("{RETURNED}{name}"), ty)
    }));
    if language == Language::Rust {
        bind_rust_parameters(&mut ctx.field_types);
    }
    if !ctx.ts_members.is_empty() {
        add_ts_members(std::mem::take(&mut ctx.ts_members), &ctx.symbols, &mut ctx.field_types);
    }
    if is_test && language.is_js() {
        let mut exported = tree.root_node().walk();
        if !tree.root_node().named_children(&mut exported).any(|part| ctx.kind_of(part) == "export_statement") {
            let of_objects = ctx.field_types.iter_mut().filter(|(_, field, _)| field.starts_with(TS_MEMBER_OF));
            of_objects.for_each(|(.., ty)| ty.insert(0, TS_ONLY_HERE));
        }
    }

    ParseOutcome::Parsed(ParsedFile {
        rel_path: rel_path.to_string(),
        language,
        hash,
        mtime,
        mtime_ns,
        file_size,
        line_count,
        is_test,
        is_es_module,
        symbols: ctx.symbols,
        imports: ctx.imports,
        calls: ctx.calls,
        local_bindings: ctx.local_bindings,
        field_types: ctx.field_types,
        literals: ctx.literals,
        file_fts_text: build_file_fts_text(&source, is_test),
        has_parse_error,
        swift_params: ctx.swift_params,
        extension_bases: ctx.extension_bases,
    })
}

fn parse_markdown(
    rel_path: &str,
    source: &str,
    hash: String,
    mtime: i64,
    line_count: usize,
    is_test: bool,
) -> ParsedFile {
    let lines: Vec<&str> = source.lines().collect();
    let mut headings: Vec<(usize, String, String)> = Vec::new();
    let mut fence_char: Option<char> = None;
    for (idx, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        // Skip `#` comments inside fenced Markdown code blocks (```python ... ``` or ~~~ ... ~~~)
        if let Some(fc) = fence_char {
            let closes = (fc == '`' && trimmed.starts_with("```"))
                || (fc == '~' && trimmed.starts_with("~~~"));
            if closes {
                fence_char = None;
            }
            continue;
        } else if trimmed.starts_with("```") {
            fence_char = Some('`');
            continue;
        } else if trimmed.starts_with("~~~") {
            fence_char = Some('~');
            continue;
        }
        if trimmed.starts_with('#') {
            let level = trimmed.chars().take_while(|c| *c == '#').count();
            if (1..=4).contains(&level) {
                let title = trimmed[level..].trim().to_string();
                if !title.is_empty() {
                    headings.push((idx + 1, title, trimmed.to_string()));
                }
            }
        }
    }

    let mut symbols = Vec::new();
    for i in 0..headings.len() {
        let (start_line, ref title, ref sig) = headings[i];
        let end_line = if i + 1 < headings.len() {
            headings[i + 1].0.saturating_sub(1).max(start_line)
        } else {
            line_count
        };
        let doc = lines
            .get(start_line..end_line.min(start_line + 3))
            .map(|sl| sl.join(" ").trim().to_string())
            .unwrap_or_default();
        let body_md = lines
            .get(start_line..end_line.min(start_line + 25))
            .map(|sl| sl.join(" ").split_whitespace().collect::<Vec<_>>().join(" "))
            .unwrap_or_default();
        symbols.push(ParsedSymbol {
            long_header: None,
            name: title.clone(),
            qualified_name: title.clone(),
            kind: SymbolKind::Heading,
            start_line,
            end_line,
            signature: sig.clone(),
            doc: truncate_str(&doc, 220),
            body_snippet: truncate_str(&body_md, 900),
            exported: true,
            is_test,
            supertypes: Vec::new(),
        });
    }

    ParsedFile {
        rel_path: rel_path.to_string(),
        language: Language::Markdown,
        hash,
        mtime,
        mtime_ns: 0,
        file_size: 0,
        line_count,
        is_test,
        is_es_module: false,
        symbols,
        imports: Vec::new(),
        calls: Vec::new(),
        local_bindings: Vec::new(),
        field_types: Vec::new(),
        literals: Vec::new(),
        file_fts_text: build_file_fts_text(source, is_test),
        has_parse_error: false,
        swift_params: Vec::new(),
        extension_bases: Vec::new(),
    }
}

fn find_brace_block_end(lines: &[&str], start_idx: usize) -> usize {
    let mut depth: i32 = 0;
    let mut saw_open = false;
    for (offset, line) in lines.iter().enumerate().skip(start_idx) {
        let mut in_sq = false;
        let mut in_dq = false;
        let mut prev_esc = false;
        for ch in line.chars() {
            if prev_esc {
                prev_esc = false;
                continue;
            }
            if ch == '\\' || ch == '`' {
                prev_esc = true;
                continue;
            }
            if ch == '\'' && !in_dq {
                in_sq = !in_sq;
                continue;
            }
            if ch == '"' && !in_sq {
                in_dq = !in_dq;
                continue;
            }
            if !in_sq && !in_dq {
                if ch == '#' {
                    break;
                }
                if ch == '{' {
                    depth += 1;
                    saw_open = true;
                } else if ch == '}' {
                    depth -= 1;
                    if saw_open && depth <= 0 {
                        return offset + 1;
                    }
                }
            }
        }
        if saw_open && depth <= 0 {
            return offset + 1;
        }
    }
    (start_idx + 1).min(lines.len().max(1))
}

fn collect_leading_comment_doc(lines: &[&str], start_idx: usize, prefixes: &[&str]) -> String {
    if start_idx == 0 {
        return String::new();
    }
    let mut docs = Vec::new();
    let mut idx = start_idx - 1;
    for _ in 0..4 {
        let trimmed = lines.get(idx).copied().unwrap_or("").trim();
        let matched = prefixes
            .iter()
            .find_map(|p| trimmed.strip_prefix(p).map(|rest| rest.trim()));
        if let Some(clean) = matched {
            if !clean.is_empty() {
                docs.push(clean.to_string());
            }
        } else {
            break;
        }
        if idx == 0 {
            break;
        }
        idx -= 1;
    }
    docs.reverse();
    truncate_str(&docs.join(" "), 220)
}

fn parse_powershell(
    rel_path: &str,
    source: &str,
    hash: String,
    mtime: i64,
    line_count: usize,
    is_test: bool,
) -> ParsedFile {
    let lines: Vec<&str> = source.lines().collect();
    let mut symbols = Vec::new();
    let mut defined_names: Vec<String> = Vec::new();

    for (idx, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        let rest = if let Some(r) = lower.strip_prefix("function ") {
            Some(&trimmed[trimmed.len() - r.len()..])
        } else if let Some(r) = lower.strip_prefix("filter ") {
            Some(&trimmed[trimmed.len() - r.len()..])
        } else {
            None
        };
        if let Some(after_kw) = rest {
            let raw_name = after_kw
                .split(|c: char| c.is_whitespace() || c == '(' || c == '{')
                .next()
                .unwrap_or("")
                .trim();
            let clean_name = raw_name
                .strip_prefix("script:")
                .or_else(|| raw_name.strip_prefix("global:"))
                .or_else(|| raw_name.strip_prefix("local:"))
                .unwrap_or(raw_name);
            if clean_name.len() >= 2
                && clean_name
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '_' || c == '-')
            {
                let start_line = idx + 1;
                let end_line = find_brace_block_end(&lines, idx);
                let sig = truncate_str(trimmed.trim_end_matches('{').trim(), 180);
                let doc = collect_leading_comment_doc(&lines, idx, &["#"]);
                let body = lines
                    .get(idx..end_line.min(idx + 35))
                    .map(|sl| sl.join(" ").split_whitespace().collect::<Vec<_>>().join(" "))
                    .unwrap_or_default();
                defined_names.push(clean_name.to_string());
                symbols.push(ParsedSymbol {
                    long_header: None,
                    name: clean_name.to_string(),
                    qualified_name: clean_name.to_string(),
                    kind: SymbolKind::Function,
                    start_line,
                    end_line,
                    signature: sig,
                    doc,
                    body_snippet: truncate_str(&body, 900),
                    exported: true,
                    is_test,
                    supertypes: Vec::new(),
                });
            }
        }
    }

    let mut calls = Vec::new();
    if !defined_names.is_empty() {
        for sym in &symbols {
            for ln in (sym.start_line + 1)..=sym.end_line.min(lines.len()) {
                let text = lines[ln - 1].split('#').next().unwrap_or("");
                for tok in text.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-') {
                    if tok != sym.name && defined_names.iter().any(|n| n.eq_ignore_ascii_case(tok)) {
                        calls.push(ParsedCall {
                            caller_qualified_name: sym.qualified_name.clone(),
                            receiver: None,
                            callee_name: tok.to_string(),
                            line: ln,
                            arg_count: None,
                            labels: None,
                        });
                    }
                }
            }
        }
    }

    let file_stem = Path::new(rel_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("script");
    if symbols.is_empty()
        || !symbols
            .iter()
            .any(|s| s.name.eq_ignore_ascii_case(file_stem))
    {
        let doc = collect_leading_comment_doc(&lines, lines.iter().position(|l| {
            let t = l.trim();
            !t.is_empty() && !t.starts_with('#')
        }).unwrap_or(0), &["#"]);
        let body = lines
            .iter()
            .take(45)
            .copied()
            .collect::<Vec<_>>()
            .join(" ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        symbols.insert(
            0,
            ParsedSymbol {
                long_header: None,
                name: file_stem.to_string(),
                qualified_name: file_stem.to_string(),
                kind: SymbolKind::Module,
                start_line: 1,
                end_line: line_count.max(1),
                signature: format!("powershell script {}", rel_path),
                doc,
                body_snippet: truncate_str(&body, 1200),
                exported: true,
                is_test,
                supertypes: Vec::new(),
            },
        );
    }

    ParsedFile {
        rel_path: rel_path.to_string(),
        language: Language::PowerShell,
        hash,
        mtime,
        mtime_ns: 0,
        file_size: 0,
        line_count,
        is_test,
        is_es_module: false,
        symbols,
        imports: Vec::new(),
        calls,
        local_bindings: Vec::new(),
        field_types: Vec::new(),
        literals: Vec::new(),
        file_fts_text: build_file_fts_text(source, is_test),
        has_parse_error: false,
        swift_params: Vec::new(),
        extension_bases: Vec::new(),
    }
}

fn parse_shell(
    rel_path: &str,
    source: &str,
    hash: String,
    mtime: i64,
    line_count: usize,
    is_test: bool,
) -> ParsedFile {
    let lines: Vec<&str> = source.lines().collect();
    let mut symbols = Vec::new();
    let mut defined_names: Vec<String> = Vec::new();

    for (idx, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let fn_name = if let Some(after) = trimmed.strip_prefix("function ") {
            let cand = after
                .split(|c: char| c.is_whitespace() || c == '(' || c == '{')
                .next()
                .unwrap_or("");
            if is_ident(cand) { Some(cand) } else { None }
        } else if let Some((lhs, rhs)) = trimmed.split_once("()") {
            let cand = lhs.trim();
            let rhs_t = rhs.trim();
            if is_ident(cand) && (rhs_t.is_empty() || rhs_t.starts_with('{')) {
                Some(cand)
            } else {
                None
            }
        } else {
            None
        };
        if let Some(name) = fn_name {
            let start_line = idx + 1;
            let end_line = find_brace_block_end(&lines, idx);
            let sig = truncate_str(trimmed.trim_end_matches('{').trim(), 180);
            let doc = collect_leading_comment_doc(&lines, idx, &["#"]);
            let body = lines
                .get(idx..end_line.min(idx + 35))
                .map(|sl| sl.join(" ").split_whitespace().collect::<Vec<_>>().join(" "))
                .unwrap_or_default();
            defined_names.push(name.to_string());
            symbols.push(ParsedSymbol {
                long_header: None,
                name: name.to_string(),
                qualified_name: name.to_string(),
                kind: SymbolKind::Function,
                start_line,
                end_line,
                signature: sig,
                doc,
                body_snippet: truncate_str(&body, 900),
                exported: true,
                is_test,
                supertypes: Vec::new(),
            });
        }
    }

    let mut calls = Vec::new();
    if !defined_names.is_empty() {
        for sym in &symbols {
            for ln in (sym.start_line + 1)..=sym.end_line.min(lines.len()) {
                let text = lines[ln - 1].split('#').next().unwrap_or("");
                for tok in text.split(|c: char| !c.is_alphanumeric() && c != '_') {
                    if tok != sym.name && defined_names.iter().any(|n| n == tok) {
                        calls.push(ParsedCall {
                            caller_qualified_name: sym.qualified_name.clone(),
                            receiver: None,
                            callee_name: tok.to_string(),
                            line: ln,
                            arg_count: None,
                            labels: None,
                        });
                    }
                }
            }
        }
    }

    let file_stem = Path::new(rel_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("script");
    if symbols.is_empty()
        || !symbols
            .iter()
            .any(|s| s.name.eq_ignore_ascii_case(file_stem))
    {
        let first_code = lines
            .iter()
            .position(|l| {
                let t = l.trim();
                !t.is_empty() && !t.starts_with('#')
            })
            .unwrap_or(0);
        let doc = collect_leading_comment_doc(&lines, first_code, &["#"]);
        let body = lines
            .iter()
            .take(45)
            .copied()
            .collect::<Vec<_>>()
            .join(" ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        symbols.insert(
            0,
            ParsedSymbol {
                long_header: None,
                name: file_stem.to_string(),
                qualified_name: file_stem.to_string(),
                kind: SymbolKind::Module,
                start_line: 1,
                end_line: line_count.max(1),
                signature: format!("shell script {}", rel_path),
                doc,
                body_snippet: truncate_str(&body, 1200),
                exported: true,
                is_test,
                supertypes: Vec::new(),
            },
        );
    }

    ParsedFile {
        rel_path: rel_path.to_string(),
        language: Language::Shell,
        hash,
        mtime,
        mtime_ns: 0,
        file_size: 0,
        line_count,
        is_test,
        is_es_module: false,
        symbols,
        imports: Vec::new(),
        calls,
        local_bindings: Vec::new(),
        field_types: Vec::new(),
        literals: Vec::new(),
        file_fts_text: build_file_fts_text(source, is_test),
        has_parse_error: false,
        swift_params: Vec::new(),
        extension_bases: Vec::new(),
    }
}

fn parse_sql(
    rel_path: &str,
    source: &str,
    hash: String,
    mtime: i64,
    line_count: usize,
    is_test: bool,
) -> ParsedFile {
    let lines: Vec<&str> = source.lines().collect();
    let mut symbols = Vec::new();

    let mut i = 0usize;
    while i < lines.len() {
        let trimmed = lines[i].trim();
        if trimmed.is_empty() || trimmed.starts_with("--") {
            i += 1;
            continue;
        }
        let words: Vec<&str> = trimmed
            .split(|c: char| c.is_whitespace() || c == '(' || c == ';')
            .filter(|w| !w.is_empty())
            .collect();
        let w0 = words.first().copied().unwrap_or("").to_ascii_uppercase();
        if w0 == "CREATE" || w0 == "ALTER" || w0 == "DROP" {
            let mut idx = 1usize;
            while idx < words.len() {
                let wu = words[idx].to_ascii_uppercase();
                if matches!(
                    wu.as_str(),
                    "OR" | "REPLACE" | "TEMP" | "TEMPORARY" | "UNIQUE" | "VIRTUAL" | "MATERIALIZED"
                ) {
                    idx += 1;
                } else {
                    break;
                }
            }
            let obj_kind = words.get(idx).copied().unwrap_or("").to_ascii_uppercase();
            if matches!(
                obj_kind.as_str(),
                "TABLE" | "VIEW" | "INDEX" | "TRIGGER" | "FUNCTION" | "PROCEDURE"
            ) {
                idx += 1;
                // Skip optional IF NOT EXISTS / IF EXISTS
                if words
                    .get(idx)
                    .map(|w| w.eq_ignore_ascii_case("IF"))
                    .unwrap_or(false)
                {
                    idx += 1;
                    if words
                        .get(idx)
                        .map(|w| w.eq_ignore_ascii_case("NOT"))
                        .unwrap_or(false)
                    {
                        idx += 1;
                    }
                    if words
                        .get(idx)
                        .map(|w| w.eq_ignore_ascii_case("EXISTS"))
                        .unwrap_or(false)
                    {
                        idx += 1;
                    }
                }
                if let Some(raw_name) = words.get(idx) {
                    let clean_name = raw_name
                        .trim_matches(|c| c == '"' || c == '`' || c == '[' || c == ']' || c == ';');
                    if !clean_name.is_empty() {
                        let start_line = i + 1;
                        let mut end_line = start_line;
                        for j in i..lines.len() {
                            end_line = j + 1;
                            if lines[j].contains(';') {
                                break;
                            }
                        }
                        let sym_kind = match obj_kind.as_str() {
                            "FUNCTION" | "PROCEDURE" | "TRIGGER" => SymbolKind::Function,
                            "INDEX" => SymbolKind::Constant,
                            _ => SymbolKind::Struct,
                        };
                        let qualified = if w0 == "ALTER" || w0 == "DROP" {
                            format!("{}::{}", w0, clean_name)
                        } else {
                            clean_name.to_string()
                        };
                        let doc = collect_leading_comment_doc(&lines, i, &["--"]);
                        let body = lines
                            .get(i..end_line.min(i + 30))
                            .map(|sl| sl.join(" ").split_whitespace().collect::<Vec<_>>().join(" "))
                            .unwrap_or_default();
                        symbols.push(ParsedSymbol {
                            long_header: None,
                            name: clean_name.to_string(),
                            qualified_name: qualified,
                            kind: sym_kind,
                            start_line,
                            end_line,
                            signature: truncate_str(trimmed, 180),
                            doc,
                            body_snippet: truncate_str(&body, 900),
                            exported: true,
                            is_test,
                            supertypes: Vec::new(),
                        });
                        i = end_line;
                        continue;
                    }
                }
            }
        }
        i += 1;
    }

    // Always index the SQL file stem (e.g. `042_exact_border`) as a module-level symbol with its body
    // so queries like "migration 42 exact border" hit the migration file directly even when it only
    // alters columns or runs DML (`UPDATE`/`INSERT`).
    let file_stem = Path::new(rel_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("migration");
    if symbols.is_empty()
        || !symbols
            .iter()
            .any(|s| s.name.eq_ignore_ascii_case(file_stem))
    {
        let first_stmt = lines
            .iter()
            .position(|l| {
                let t = l.trim();
                !t.is_empty() && !t.starts_with("--")
            })
            .unwrap_or(0);
        let doc = collect_leading_comment_doc(&lines, first_stmt, &["--"]);
        let body = lines
            .iter()
            .take(50)
            .copied()
            .collect::<Vec<_>>()
            .join(" ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        symbols.insert(
            0,
            ParsedSymbol {
                long_header: None,
                name: file_stem.to_string(),
                qualified_name: file_stem.to_string(),
                kind: SymbolKind::Module,
                start_line: 1,
                end_line: line_count.max(1),
                signature: format!("sql {}", rel_path),
                doc,
                body_snippet: truncate_str(&body, 1200),
                exported: true,
                is_test,
                supertypes: Vec::new(),
            },
        );
    }

    ParsedFile {
        rel_path: rel_path.to_string(),
        language: Language::Sql,
        hash,
        mtime,
        mtime_ns: 0,
        file_size: 0,
        line_count,
        is_test,
        is_es_module: false,
        symbols,
        imports: Vec::new(),
        calls: Vec::new(),
        local_bindings: Vec::new(),
        field_types: Vec::new(),
        literals: Vec::new(),
        file_fts_text: build_file_fts_text(source, is_test),
        has_parse_error: false,
        swift_params: Vec::new(),
        extension_bases: Vec::new(),
    }
}

struct NestedSpan {
    sym_idx: usize,
    sym_end: usize,
    call_start: usize,
    call_end: usize,
    bind_start: usize,
    bind_end: usize,
}

struct ExtractCtx<'a, 't> {
    source: &'a str,
    lines: Vec<&'a str>,
    language: Language,
    ids: &'static LangTables,
    file_is_test: bool,
    in_test_depth: usize,
    in_type_checking_depth: usize,
    in_ambient_depth: usize,
    in_ts_type_depth: usize,
    ts_decorated_class_depth: usize,
    in_anon_class_depth: usize,
    /// Java: the named supertype and body byte range of each enclosing anonymous class
    /// (`new T() { .. }`), or "" for an enum constant body. Bare calls inside the body resolve on
    /// it first.
    java_anon_types: Vec<(String, usize, usize)>,
    /// JS and TS: what `const { a } = await import('./m')` binds.
    loaded_imports: Vec<ParsedImport>,
    /// Java: the variables and fields in scope at this point of the walk, as (name, argument type hint, end
    /// byte of the scope). No hint means the declaration does not show the type.
    java_locals: Vec<(&'a str, Option<String>, usize)>,
    /// C++: the parameters of the templates around, each with the byte its template ends at.
    cpp_template_params: Vec<(&'a str, usize)>,
    /// Java: the type variables with a bound, what `java_type` gives for them, and where they end.
    java_type_vars: Vec<(&'a str, String, usize)>,
    /// C++: the variables of a class of the repo declared last by that name, and whether each is an object
    /// or a pointer to one.
    cpp_objects: FastMap<String, bool>,
    /// The first and the last line on which a binding holds, by its number.
    binding_lines: FastMap<usize, (usize, usize)>,
    /// The lines of the other variables that have the name and the type of a binding.
    same_type_lines: Vec<(usize, (usize, usize))>,
    /// Kotlin: the lambdas whose `it` has its type.
    kotlin_its: FastSet<usize>,
    /// The locals without a known type: the hash of the name, the node of the function, the lines.
    untyped_locals: Vec<(u64, usize, (usize, usize))>,
    /// C++: the variables and functions of the file that have the type `int`.
    cpp_plain_globals: FastSet<String>,
    in_interface_depth: usize,
    symbols: Vec<ParsedSymbol>,
    imports: Vec<ParsedImport>,
    calls: Vec<ParsedCall>,
    local_bindings: Vec<(String, String, String)>,
    local_binding_index: FastMap<String, FastMap<String, usize>>,
    field_types: Vec<(String, String, String)>,
    literals: Vec<(String, usize)>,
    scope_stack: Vec<String>,
    scope_is_namespace: Vec<bool>,
    active_fn_stack: Vec<String>,
    /// The nodes of the functions in `active_fn_stack`, each with its first and last line.
    fn_nodes: Vec<(usize, (usize, usize))>,
    /// JS: how many scopes were open where each function of `active_fn_stack` starts.
    fn_scopes: Vec<usize>,
    /// The hashes of the names in `active_fn_stack` so far, and those that came twice: an overload,
    /// `it('works')`.
    seen_fns: FastSet<u64>,
    repeated_fns: FastSet<String>,
    /// Swift, Kotlin: the functions in other functions.
    inner_fns: Vec<InnerFn>,
    /// JS `let x;`: the name, the lines it holds on, and what `js_block_lines` says of them.
    js_untyped: Vec<(&'a str, (usize, usize), Option<(usize, usize)>)>,
    /// JS: what an object gets under its own name, `{ open }` or `exports.open = open`.
    js_members: FastSet<&'a str>,
    macro_depth: usize,
    /// Ruby: the locals outside every method, with the end of the block that they hold in.
    ruby_locals: FastMap<&'a str, usize>,
    /// Ruby: the names without brackets outside every method. They are calls, unless a `let(:name)`
    /// of the file defines them.
    ruby_loose: Vec<ParsedCall>,
    ruby_lets: FastSet<&'a str>,
    /// Rust: the modules that this file holds itself: `mod convert { .. }`.
    rust_inline_mods: FastSet<&'a str>,
    seen_type_refs: FastSet<(String, String, usize)>,
    local_reexports: FastSet<&'a str>,
    ts_value_idents: FastSet<&'a str>,
    ts_decorated_param_types: FastSet<&'a str>,
    /// JS: the lines on which the local functions of the file start, by their qualified names.
    local_fn_lines: FastMap<String, usize>,
    /// JS: the entries `handler: () => {}` of objects that go to something else, by their nodes. No call names such a function.
    js_entries: FastSet<usize>,
    /// JS: the classes whose prototypes variables hold: `var proto = Parser.prototype`.
    js_prototypes: FastMap<&'a str, &'a str>,
    nested_spans: Vec<NestedSpan>,
    /// C# Moq mocks of this file: variable or field name -> mocked type (`Mock<IFoo> foo`).
    cs_mock_types: HashMap<String, String>,
    /// C# `using Alias = Namespace.Type;` of this file: alias -> dotted target.
    cs_type_aliases: HashMap<String, String>,
    /// C# Moq setup lambdas: (byte range, parameter, mocked type). A call on the parameter
    /// inside the range calls the mocked type.
    cs_mock_lambdas: Vec<(usize, usize, String, String)>,
    returned_idents: FastSet<(String, String)>,
    /// Python: the names of the functions in functions so far.
    py_inner: FastSet<String>,
    /// JS, Python: what the `return` statements of a function without a declared type give.
    returned: FastMap<String, Option<String>>,
    local_obj_return_idents: FastMap<(String, String), Vec<String>>,
    /// JS: the names that the `return`s of the last block give, by its node (`is_js_object_of_function`).
    js_given: std::cell::RefCell<(usize, Vec<String>)>,
    ts_members: Vec<TsMember<'a>>,
    ts_method_last_idx: FastMap<String, usize>,
    ts_class_body_methods: std::cell::RefCell<FastMap<usize, FastSet<String>>>,
    // `(node, sib_start, child_idx, sib_end)` where `sibling_arena[sib_start..sib_end]` holds
    // the children of `node`'s parent, and `sib_end` tracks the arena watermark after `node`'s children.
    ancestors: Vec<(Node<'t>, usize, usize, usize)>,
    sibling_arena: Vec<Node<'t>>,
    /// See `ParsedFile::swift_params`.
    swift_params: Vec<(usize, Box<str>)>,
    /// See `ParsedFile::extension_bases`.
    extension_bases: Vec<(String, String)>,
    /// Declarations with a syntax error, by the node they belong in (`broken_files`).
    broken: FastMap<usize, Vec<Node<'t>>>,
}

impl<'a, 't> ExtractCtx<'a, 't> {
    #[inline]
    fn text(&self, node: Node) -> &'a str {
        self.source
            .get(node.start_byte()..node.end_byte())
            .unwrap_or("")
    }

    #[inline]
    fn field<'n>(&self, node: Node<'n>, id: u16) -> Option<Node<'n>> {
        if id == 0 {
            None
        } else {
            node.child_by_field_id(id)
        }
    }

    #[inline]
    fn kind_of<'n>(&self, node: impl std::borrow::Borrow<Node<'n>>) -> &'static str {
        self.ids.kind_name(node.borrow().kind_id())
    }

    #[inline]
    fn parent_of(&self, n: Node<'t>) -> Option<Node<'t>> {
        let target_id = n.id();
        for i in (0..self.ancestors.len()).rev() {
            if self.ancestors[i].0.id() == target_id {
                return if i > 0 {
                    Some(self.ancestors[i - 1].0)
                } else {
                    None
                };
            }
        }
        n.parent()
    }

    /// O(1) slice of all preceding siblings of `n` (in source order; iterate `.iter().rev()`).
    /// Returns `Some(slice)` whenever `n` is on the active DFS stack and `sibling_arena` is active.
    #[inline]
    fn prev_siblings(&self, n: Node<'t>) -> Option<&[Node<'t>]> {
        if self.sibling_arena.is_empty() {
            return None;
        }
        let target_id = n.id();
        for i in (0..self.ancestors.len()).rev() {
            let (anc, sib_start, child_idx, _) = self.ancestors[i];
            if anc.id() == target_id {
                if i == 0 {
                    return Some(&[]);
                }
                let end = sib_start + child_idx;
                if end <= self.sibling_arena.len() {
                    return Some(&self.sibling_arena[sib_start..end]);
                }
                return None;
            }
        }
        None
    }

    #[inline]
    fn prev_sibling_of(&self, n: Node<'t>) -> Option<Node<'t>> {
        if let Some(prevs) = self.prev_siblings(n) {
            return prevs.last().copied();
        }
        n.prev_sibling()
    }

    #[inline]
    fn prev_named_sibling_of(&self, n: Node<'t>) -> Option<Node<'t>> {
        if let Some(prevs) = self.prev_siblings(n) {
            return prevs.iter().rev().copied().find(|ch| ch.is_named());
        }
        n.prev_named_sibling()
    }

    fn current_caller(&self) -> String {
        self.active_fn_stack
            .last()
            .cloned()
            .unwrap_or_else(|| "<module>".to_string())
    }

    /// Python: the name of a class in a function, or of a member of one: that of the function, then the
    /// classes in it (`Tests::test_save::PriceForm::clean`).
    fn py_local_name(&self, name: &str, node: Node<'t>) -> String {
        let function = self.fn_nodes.last().map(|(function, _)| *function);
        let around = self.ancestors.iter().rev().map(|(around, ..)| *around).filter(|around| around.id() != node.id());
        let classes = around.take_while(|around| Some(around.id()) != function).filter(|n| self.kind_of(*n) == "class_definition").count();
        let inner = self.scope_stack.len().saturating_sub(classes);
        let mut full = self.current_caller();
        for part in self.scope_stack[inner..].iter().map(String::as_str).chain([name]) {
            full.push_str("::");
            full.push_str(part);
        }
        full
    }

    /// Swift call sites: a call in a type body outside any function (a property initializer,
    /// a property wrapper `@Option(...)`) belongs to the type, so the type lists it as a callee.
    fn swift_caller(&self) -> String {
        match (self.active_fn_stack.last(), self.scope_stack.is_empty()) {
            (Some(f), _) => f.clone(),
            (None, false) => self.scope_stack.join("::"),
            (None, true) => "<module>".to_string(),
        }
    }

    #[inline]
    fn push_local_binding(&mut self, scope: String, var: String, ty: String) {
        let idx = self.local_bindings.len();
        match self.local_binding_index.get_mut(&scope) {
            Some(names) => names.insert(var.clone(), idx),
            None => self.local_binding_index.entry(scope.clone()).or_default().insert(var.clone(), idx),
        };
        self.local_bindings.push((scope, var, ty));
    }

    /// Swift, Kotlin: the name of a function in another one (`Tests::check` in `Tests::testLoad`) does not
    /// lead to the locals around it, nor does that of a method in JS (`Model::save` of a class in a function). The ones
    /// that its calls are on become its own, and in JS the ones that it calls or hands on.
    fn share_outer_locals(&mut self) {
        let inner_fns = std::mem::take(&mut self.inner_fns);
        if inner_fns.is_empty() {
            return;
        }
        let holds = |(from, to): (usize, usize), line: usize| from <= line && line <= to;
        let mut by_name: FastMap<&str, Vec<usize>> = FastMap::default();
        for (at, inner) in inner_fns.iter().enumerate() {
            by_name.entry(&inner.qname).or_default().push(at);
        }
        let mut wanted: Vec<(usize, String, usize)> = Vec::new();
        for call in &self.calls {
            let on = call.receiver.as_deref();
            let name = match on {
                None | Some("@val") if self.language.is_js() => Some(call.callee_name.as_str()),
                Some(on) if self.language.is_js() => first_name(on.trim_start_lit("@val:").trim_start_lit("@prop:")),
                on => on.and_then(first_name),
            };
            let Some(name) = name else { continue };
            let mut caller = call.caller_qualified_name.as_str();
            // `Model::save::check` sees what `Model::save` does.
            while self.language.is_js() && !by_name.contains_key(caller) {
                let Some((outer, _)) = caller.rsplit_once_cc() else { break };
                caller = outer;
            }
            let around = by_name.get(caller).into_iter().flatten().copied();
            let around = around.filter(|at| holds(inner_fns[*at].lines, call.line));
            if let Some(at) = around.min_by_key(|at| inner_fns[*at].lines.1 - inner_fns[*at].lines.0) {
                wanted.push((at, name.to_string(), call.line));
            }
        }
        let mut seen: FastSet<(usize, String)> = FastSet::default();
        while let Some((at, name, line)) = wanted.pop() {
            let inner = &inner_fns[at];
            if !seen.insert((at, name.clone())) || self.own_local(&inner.qname, inner.node, &name, line).is_some() {
                continue;
            }
            let mut from = Some(inner);
            let mut found = None;
            while let Some(f) = from.filter(|_| found.is_none()) {
                found = self.own_local(&f.outer, f.outer_node, &name, line);
                from = inner_fns.iter().find(|outer| outer.node == f.outer_node);
            }
            let Some(ty) = found.filter(|ty| !ty.is_empty()) else { continue };
            if let Some(first) = ty.strip_prefix(VALUE_PATH).and_then(|path| first_name(lambdas_and_path(path).1)) {
                wanted.push((at, first.to_string(), line));
            }
            let ty = on_lines(inner.lines, &ty);
            match self.local_binding_index.get(&inner.qname).and_then(|names| names.get(&name)).copied() {
                Some(known) => {
                    self.split_binding(known);
                    if self.local_bindings[known].2.starts_with(NEXT_BINDING) {
                        self.local_bindings[known].2.push_str(&ty);
                    }
                }
                None => self.push_local_binding(inner.qname.clone(), name, ty),
            }
        }
    }

    /// The type that the local of the binding `at` has on a line, if it is there.
    fn binding_on_line(&self, at: usize, line: usize) -> Option<&str> {
        let types = &self.local_bindings[at].2;
        let same = self.same_type_lines.iter().filter(|(binding, _)| *binding == at).map(|(_, lines)| *lines);
        let mut lines = self.binding_lines.get(&at).copied().into_iter().chain(same);
        let is_here = types.starts_with(NEXT_BINDING) || lines.any(|(from, to)| from <= line && line <= to);
        type_on_line(types, line).filter(|_| is_here)
    }

    /// The type of the local `name` of a function where `line` is, empty when it is not known.
    fn own_local(&self, function: &str, node: usize, name: &str, line: usize) -> Option<String> {
        let known = self.local_binding_index.get(function).and_then(|names| names.get(name));
        if let Some(ty) = known.and_then(|&at| self.binding_on_line(at, line)) {
            return Some(ty.to_string());
        }
        let holds = |(from, to): (usize, usize)| from <= line && line <= to;
        let hash = name_hash(name);
        self.untyped_locals.iter().any(|(other, of, lines)| *other == hash && *of == node && holds(*lines)).then(String::new)
    }

    /// Rust: whether `name` is a variable where `line` is: `if let Some(check) = &self.check { check(1) }`.
    fn is_rust_variable(&self, name: &str, line: usize) -> bool {
        let (Some(function), Some(&(node, (start, _)))) = (self.active_fn_stack.last(), self.fn_nodes.last()) else { return false };
        let known = self.local_binding_index.get(function).and_then(|names| names.get(name));
        let hash = name_hash(name);
        let mut untyped = self.untyped_locals.iter().rev().take_while(|(_, _, (from, _))| start <= *from);
        let is_known = known.is_some_and(|&at| self.binding_on_line(at, line).is_some())
            || untyped.any(|(other, of, (from, to))| *other == hash && *of == node && *from <= line && line <= *to);
        is_known && !self.is_in_rust_value_of(name, line)
    }

    /// Rust: whether the walk is in the `path(x)` of `let path = path(x);` on one line.
    fn is_in_rust_value_of(&self, name: &str, line: usize) -> bool {
        let around = self.ancestors.iter().map(|(node, ..)| *node).rev().take_while(|node| node.start_position().row + 1 == line);
        around.take_while(|node| self.kind_of(*node) != "block").any(|node| {
            let pattern = matches!(self.kind_of(node), "let_declaration" | "let_condition").then(|| node.child_by_field_id(self.ids.f_pattern)).flatten();
            pattern.is_some_and(|pattern| self.text(pattern).split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|word| word == name))
        })
    }

    /// The walk comes into the function `qname`.
    fn enter_fn(&mut self, qname: String, node: Node<'t>) {
        let has_inner = self.language.is_js() || matches!(self.language, Language::Swift | Language::Kotlin);
        if let (true, Some(outer), Some(&(outer_node, _))) = (has_inner, self.active_fn_stack.last(), self.fn_nodes.last()) {
            let is_below = qname.strip_prefix(outer.as_str()).is_some_and(|rest| rest.starts_with("::"));
            let between = || self.ancestors.iter().rev().map(|(node, ..)| *node).take_while(|node| node.id() != outer_node);
            // Swift: the methods of a type see no locals of the function around the type.
            let is_method = self.language == Language::Swift && between().any(|node| self.kind_of(node).ends_with("class_body"));
            if !is_below && !is_method {
                let lines = (node.start_position().row + 1, node.end_position().row + 1);
                self.inner_fns.push(InnerFn { qname: qname.clone(), node: node.id(), lines, outer: outer.clone(), outer_node });
            }
        }
        if self.language.types_on_lines() && !self.seen_fns.insert(name_hash(&qname)) && self.repeated_fns.insert(qname.clone()) {
            // What the first function of that name declares holds on its own lines.
            let bound: Vec<usize> = self.local_binding_index.get(&qname).into_iter().flat_map(|names| names.values().copied()).collect();
            for at in bound {
                self.split_binding(at);
            }
        }
        self.active_fn_stack.push(qname);
        self.fn_scopes.push(self.scope_stack.len());
        self.fn_nodes.push((node.id(), (node.start_position().row + 1, node.end_position().row + 1)));
    }

    /// Whether the function around calls `name` in `call` each time it runs: no condition, loop or closure is before it, and
    /// nothing that can leave the function.
    fn always_calls(&self, call: Node<'t>, name: &str) -> bool {
        let Some(&(function, _)) = self.fn_nodes.last() else { return false };
        let Some(at) = self.ancestors.iter().rposition(|(node, ..)| node.id() == function) else { return false };
        let around: Vec<Node<'t>> = self.ancestors[at..].iter().map(|(node, ..)| *node).collect();
        let is_body = |pair: &[Node<'t>]| {
            self.kind_of(pair[1]) == "function_body" || pair[0].child_by_field_id(self.ids.f_body).is_some_and(|body| body.id() == pair[1].id())
        };
        let Some(first) = around.windows(2).position(is_body) else { return false };
        let around = &around[first + 1..];
        // `x.run() if x`, `[x.run() for x in all]`: the condition is behind the call.
        let has_condition_behind = |node: &Node<'t>| match self.language {
            Language::Python => {
                let kind = self.kind_of(*node);
                kind == "conditional_expression" || kind == "generator_expression" || kind.ends_with("comprehension")
            }
            Language::Ruby => self.kind_of(*node).ends_with("_modifier"),
            _ => false,
        };
        if around.iter().any(has_condition_behind) {
            return false;
        }
        let holds_call = |node: Option<Node<'t>>| node.is_some_and(|node| around.iter().any(|around| around.id() == node.id()));
        let mut cursor = around[0].walk();
        loop {
            let node = cursor.node();
            let kind = self.kind_of(node);
            let is_text = (kind.contains("comment") || kind.contains("string")) && !holds_call(Some(node));
            if !is_text && cursor.goto_first_child() {
                continue;
            }
            let word = if is_text { "" } else { self.text(node) };
            let is_in_call = node.start_byte() >= call.start_byte();
            if is_in_call && word == name {
                return true;
            }
            let is_start = node.start_byte() == around[0].start_byte();
            let stops = match word {
                // Without the call in it, a block can only end the function by one of the words below.
                "if" | "else" | "elif" | "elsif" | "unless" | "switch" | "case" | "when" | "match" | "for" | "foreach" | "while" | "until"
                | "loop" | "do" | "catch" | "except" | "rescue" | "ensure" | "finally" | "select" => holds_call(node.parent()),
                "guard" | "goto" => true,
                // Swift `try load()` is no block.
                "try" => self.language != Language::Swift,
                "return" | "throw" | "raise" | "yield" | "co_return" => !holds_call(node.parent()),
                // `a?.run()`
                "?." | "&." | "?->" => is_in_call,
                "?" => self.language == Language::Rust || is_in_call || holds_call(node.parent()),
                "|" => self.language == Language::Rust || holds_call(node.parent()),
                "{" | "=>" => !is_start && holds_call(node.parent()),
                "->" => self.language == Language::Java && holds_call(node.parent()),
                "&&" | "||" | "??" | "?:" | "and" | "or" | "function" | "fn" | "func" | "lambda" => holds_call(node.parent()),
                _ => false,
            };
            if stops || node.start_byte() >= call.end_byte() {
                return false;
            }
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    return false;
                }
            }
        }
    }

    /// C++: `Print<N - 1>::run()` and `run(rest...)` in a template run the same code for other types, until another template
    /// ends it. In `template <> struct Print<Row>`, `Print<int>::run()` is another function.
    fn is_template_step(&self, call: Node<'t>) -> bool {
        if self.language != Language::Cpp {
            return false;
        }
        let text = |field| call.child_by_field_id(field).map_or("", |node| self.text(node));
        let (function, args) = (text(self.ids.f_function), text(self.ids.f_arguments));
        let of_template = function.rsplit_once("::").is_some_and(|(scope, _)| scope.contains('<'));
        let class = self.ancestors.iter().rev().find(|(node, ..)| matches!(self.kind_of(*node), "class_specifier" | "struct_specifier"));
        let is_special = class.and_then(|(class, ..)| class.child_by_field_id(self.ids.f_name)).is_some_and(|name| self.kind_of(name) == "template_type");
        of_template && !is_special || args.contains("...") || function.contains("...") || function.replace("->", "").contains('-')
    }

    /// JS: the lines of the closure or block that a name declared here belongs to, when that is less
    /// than the indexed function around it. `None`: the name holds in that whole function, or file.
    fn js_block_lines(&self) -> Option<(usize, usize)> {
        let is_fn = |kind: &str| {
            matches!(
                kind,
                "arrow_function" | "function_expression" | "generator_function" | "function_declaration"
                    | "generator_function_declaration" | "method_definition"
            )
        };
        let mut nodes = self.ancestors.iter().rev().map(|&(node, ..)| (node, self.kind_of(node))).peekable();
        // A declared function gives its name to the block around it.
        nodes.next_if(|(_, kind)| matches!(*kind, "function_declaration" | "generator_function_declaration"));
        let mut block: Option<Node> = None;
        let mut outer_fn: Option<Node> = None;
        let mut body: Option<Node> = None;
        let mut is_var = false;
        while let Some((node, kind)) = nodes.next() {
            let is_own = self.fn_nodes.last().is_some_and(|(own, _)| *own == node.id());
            if is_fn(kind) {
                outer_fn = Some(node);
                block = block.or(outer_fn);
            } else if block.is_none() {
                if kind == "statement_block" {
                    body = Some(node);
                }
                is_var |= kind == "variable_declaration";
                let is_block = matches!(kind, "for_statement" | "for_in_statement" | "catch_clause" | "switch_body")
                    || kind == "statement_block"
                        && !nodes.peek().is_some_and(|(_, outer)| is_fn(outer) || matches!(*outer, "internal_module" | "module"));
                if is_block && !is_var && !is_own {
                    block = Some(node);
                }
            }
            if is_own {
                // `const run = () => { .. }`: the function in it is the indexed one.
                block = block.filter(|block| outer_fn.is_none_or(|own| own.id() != block.id()));
                break;
            }
        }
        let block = block?;
        // The values of the parameters do not know the names of the body: `(at = uv()) => { const uv = .. }`.
        let first = body.filter(|_| is_fn(self.kind_of(block))).and_then(|body| self.first_statement(body));
        Some((first.unwrap_or(block).start_position().row + 1, block.end_position().row + 1))
    }

    fn first_statement(&self, body: Node<'t>) -> Option<Node<'t>> {
        let mut cursor = body.walk();
        let first = body.named_children(&mut cursor).find(|part| self.kind_of(*part) != "comment");
        first
    }

    /// `js_block_lines` for `var`. Also when it is a name of the whole indexed function and the value of a
    /// parameter has the one from outside: `function mix(at = uv()) { const uv = .. }`.
    fn js_lines_of(&self, var: &str) -> Option<(usize, usize)> {
        self.js_block_lines().or_else(|| {
            let (own, (from, to)) = *self.fn_nodes.last()?;
            let at = self.ancestors.iter().rposition(|(node, ..)| node.id() == own)?;
            let params = self.text(self.ancestors[at].0.child_by_field_name("parameters")?);
            let mut words = params.split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '$')));
            if !params.contains('=') || !words.any(|word| word == var) {
                return None;
            }
            let body = self.ancestors.get(at + 1).map(|(node, ..)| *node).filter(|node| self.kind_of(*node) == "statement_block")?;
            let first = self.first_statement(body)?.start_position().row + 1;
            (first > from).then_some((first, to))
        })
    }

    /// JS: `ty` is the type of `var` on these lines, or in the whole function or file.
    fn bind_js_local(&mut self, var: &str, ty: String, lines: Option<(usize, usize)>) {
        let mut scope = self.current_caller();
        if lines.is_some() && scope == "<module>" {
            scope = CPP_LOOSE_BLOCK.to_string();
        }
        let own_lines = self.fn_nodes.last().map(|(_, lines)| *lines);
        let lines = lines.or(own_lines.filter(|_| self.repeated_fns.contains(&scope)));
        let Some(at) = self.local_binding_index.get(&scope).and_then(|names| names.get(var)).copied() else {
            let ty = match (lines, own_lines) {
                (Some(lines), _) => on_lines(lines, &ty),
                (None, Some(own)) => {
                    self.binding_lines.insert(self.local_bindings.len(), own);
                    ty
                }
                (None, None) => ty,
            };
            return self.push_local_binding(scope, var.to_string(), ty);
        };
        let known = &mut self.local_bindings[at].2;
        if lines.is_none() && !known.starts_with(NEXT_BINDING) {
            *known = ty;
            return;
        }
        if !known.starts_with(NEXT_BINDING) {
            *known = on_lines(WHOLE_FUNCTION, known);
        }
        known.push_str(&on_lines(lines.unwrap_or(WHOLE_FUNCTION), &ty));
    }

    /// JS: a function that is declared in a closure or block outside of every indexed function. It hides
    /// the variables of that name around it.
    fn bind_js_symbol(&mut self, name: &str) {
        let lines = self.js_block_lines().filter(|_| is_ident(name) && self.active_fn_stack.is_empty());
        if lines.is_some() {
            self.bind_js_local(name, BLOCK_SYMBOL.to_string(), lines);
        }
    }

    /// JS: the functions of the file that an object of it has under their names.
    fn bind_js_members(&mut self) {
        let members = std::mem::take(&mut self.js_members);
        let is_handed_on = |s: &&ParsedSymbol| s.kind == SymbolKind::Function && members.contains(s.qualified_name.as_str());
        let bound: FastSet<String> = self.symbols.iter().filter(is_handed_on).map(|s| format!(".{}", s.name)).collect();
        let mut bound: Vec<String> = bound.into_iter().collect();
        bound.sort_unstable();
        for member in bound {
            self.push_local_binding("<module>".to_string(), member, JS_MEMBER.to_string());
        }
    }

    fn bind_symbol_of_block(&mut self, name: &str, lines: (usize, usize)) {
        let bound = self.local_binding_index.get(CPP_LOOSE_BLOCK).and_then(|names| names.get(name)).copied();
        match bound.filter(|at| self.local_bindings[*at].2.starts_with(NEXT_BINDING)) {
            Some(at) => push_on_lines(&mut self.local_bindings[at].2, lines, "", BLOCK_SYMBOL),
            None => self.push_local_binding(CPP_LOOSE_BLOCK.to_string(), name.to_string(), on_lines(lines, BLOCK_SYMBOL)),
        }
    }

    /// JS: a class or type that is declared in a function or block is the one of that name there.
    fn bind_js_class(&mut self, name: &str) {
        let own = self.fn_nodes.last().map(|(_, lines)| *lines);
        if let Some(lines) = self.js_block_lines().or(own).filter(|_| is_ident(name)) {
            self.bind_symbol_of_block(name, lines);
        }
    }

    /// Ruby: a method in the block of `describe 'x' do .. end` belongs to that block.
    fn bind_ruby_method(&mut self, method: Node<'t>) {
        if !self.scope_stack.is_empty() || ruby_in_unnamed_class(method, self) {
            return;
        }
        let Some(name) = method.child_by_field_id(self.ids.f_name).map(|n| self.text(n).trim()) else { return };
        let around = std::iter::successors(self.parent_of(method), |node| self.parent_of(*node));
        let block = around.into_iter().find(|node| matches!(self.kind_of(*node), "do_block" | "block"));
        if let Some(block) = block {
            self.bind_symbol_of_block(name, (block.start_position().row + 1, block.end_position().row + 1));
        }
    }

    /// The binding `at` holds only on the lines of the variables that it stands for.
    fn split_binding(&mut self, at: usize) {
        let known = &self.local_bindings[at].2;
        let Some(first) = self.binding_lines.get(&at).filter(|_| !known.starts_with(NEXT_BINDING)) else { return };
        let others = self.same_type_lines.iter().filter(|(binding, _)| *binding == at).map(|(_, lines)| lines);
        self.local_bindings[at].2 = [first].into_iter().chain(others).map(|lines| on_lines(*lines, known)).collect();
    }

    /// The lines on which a local holds that the node of the walk declares.
    fn local_lines(&self, var: &str) -> (usize, usize) {
        let Some(&(decl, ..)) = self.ancestors.last() else { return WHOLE_FUNCTION };
        let block = self.ancestors.iter().rev().find(|(node, ..)| holds_locals(self.language, self.kind_of(*node)));
        let to = block.map_or(WHOLE_FUNCTION.1, |(node, ..)| node.end_position().row + 1);
        let mut from = decl.start_position().row + 1;
        // `q.merge(func(q Querier) {`: the parameter starts with the body.
        if self.language == Language::Go && self.kind_of(decl).ends_with("parameter_declaration") {
            let body = block.and_then(|(function, ..)| function.child_by_field_id(self.ids.f_body));
            from = body.and_then(|body| body.named_child(0)).map_or(from, |first| first.start_position().row + 1);
        }
        // `let v = v.value()`: the value has the `v` from before.
        let is_condition = self.language == Language::Swift && matches!(self.kind_of(decl), "if_statement" | "while_statement" | "guard_statement");
        let value = match (self.language, self.kind_of(decl)) {
            (Language::Rust, "let_declaration" | "let_condition" | "for_expression") | (Language::Swift, "property_declaration")
                | (Language::Go, "var_spec") => decl.child_by_field_id(self.ids.f_value),
            (Language::Go, "short_var_declaration" | "range_clause" | "receive_statement") => decl.child_by_field_id(self.ids.f_right),
            (Language::Kotlin, "property_declaration") => decl.named_child(decl.named_child_count().saturating_sub(1) as u32),
            (Language::Kotlin, "for_statement") => decl.named_child(1),
            _ if is_condition => {
                let mut cursor = decl.walk();
                decl.named_children(&mut cursor).take_while(|part| self.kind_of(*part) != "statements").last()
            }
            _ => None,
        };
        let Some(value) = value else { return (from, to) };
        let text = if is_condition { &self.source[decl.start_byte()..value.end_byte()] } else { self.text(value) };
        let is_name = |c: char| c.is_alphanumeric() || c == '_';
        let uses = text.match_indices(var).filter(|(at, _)| {
            !text[..*at].ends_with(is_name) && !text[at + var.len()..].starts_with(is_name)
        });
        let after = value.end_position().row + 2;
        if uses.take(2).count() > is_condition as usize && after <= to { (after, to) } else { (from, to) }
    }

    /// Go, Java, Kotlin, Rust, Swift: the node of the walk declares the local `var`. `ty` is empty when its type
    /// is not known. The first type of a name holds in the whole function, until another variable of
    /// the name has another one. See `type_on_line`.
    fn bind_in_block(&mut self, scope: String, var: &str, ty: &str) {
        self.bind_on_these(scope, var, ty, self.local_lines(var), false);
    }

    /// `is_checked`: the type comes from a check of a variable that is declared somewhere else.
    fn bind_on_these(&mut self, scope: String, var: &str, ty: &str, lines: (usize, usize), is_checked: bool) {
        let function = self.fn_nodes.last().map_or(0, |(node, _)| *node);
        let bound = |scope: &str| self.local_binding_index.get(scope).and_then(|names| names.get(var)).copied();
        if let Some(at) = bound(&scope) {
            let ty = if ty.is_empty() { self.untyped() } else { ty };
            let known = &self.local_bindings[at].2;
            if known == ty {
                self.same_type_lines.push((at, lines));
                return;
            }
            self.split_binding(at);
            let types = &mut self.local_bindings[at].2;
            push_on_lines(types, lines, if is_checked { CHECKED } else { "" }, ty);
        } else if !ty.is_empty() {
            let name = name_hash(var);
            let untyped = self.untyped_locals.iter().filter(|(other, of, _)| *other == name && *of == function);
            let mut types: String = untyped.map(|(.., lines)| on_lines(*lines, self.untyped())).collect();
            // `try (Reader reader = ..)`: elsewhere the name is mostly something else.
            let is_short = self.language == Language::Kotlin && var == "it" || self.ancestors.last().is_some_and(|(node, ..)| {
                matches!(
                    self.kind_of(*node),
                    "resource" | "instanceof_expression" | "range_clause" | "receive_statement" | "type_switch_statement" | "type_case"
                        | "let_condition" | "match_pattern"
                        | "lambda_parameters" | "lambda_parameter" | "for_statement" | "catch_block"
                )
            });
            // `labels := labels.New()`: a package elsewhere.
            let is_short = is_short || self.language == Language::Go && self.is_go_package(var);
            if is_checked {
                push_on_lines(&mut types, lines, CHECKED, ty);
            } else if types.is_empty() && !is_short && scope != CPP_LOOSE_BLOCK && !self.repeated_fns.contains(&scope) {
                self.binding_lines.insert(self.local_bindings.len(), lines);
                types.push_str(ty);
            } else {
                types.push_str(&on_lines(lines, ty));
            }
            self.push_local_binding(scope, var.to_string(), types);
        } else if bound("<module>").is_some() {
            // It hides a variable of the file.
            self.push_local_binding(scope, var.to_string(), on_lines(lines, self.untyped()));
        } else {
            self.untyped_locals.push((name_hash(var), function, lines));
        }
    }

    /// The type of a local that the parser knows nothing about.
    fn untyped(&self) -> &'static str {
        if self.language == Language::Swift { "@local" } else { UNTYPED_LOCAL }
    }

    /// Rust: the variables in a pattern, of which no type is known.
    fn bind_rust_pattern(&mut self, pattern: Node<'t>) {
        match self.kind_of(pattern) {
            "identifier" | "shorthand_field_identifier" => {
                let var = self.text(pattern);
                if var.starts_with(|c: char| c.is_ascii_lowercase()) {
                    self.bind_local(var, String::new());
                }
            }
            "parameter" | "scoped_identifier" | "scoped_type_identifier" | "token_tree" | "field_identifier" => {}
            _ => {
                let mut cursor = pattern.walk();
                for part in pattern.named_children(&mut cursor) {
                    let is_part = |field: &str| pattern.child_by_field_name(field).is_some_and(|other| other.id() == part.id());
                    if !is_part("type") && !is_part("condition") {
                        self.bind_rust_pattern(part);
                    }
                }
            }
        }
    }

    fn bind_local(&mut self, var: &str, ty: String) {
        if self.language.binds_in_blocks() && self.is_among_locals() {
            if is_ident(var) && var != "_" {
                let scope = if self.active_fn_stack.is_empty() { CPP_LOOSE_BLOCK.to_string() } else { self.current_caller() };
                self.bind_in_block(scope, var, &ty);
            }
        } else if is_ident(var) && !ty.is_empty() {
            if self.language.is_js() {
                return self.bind_js_local(var, ty, self.js_lines_of(var));
            }
            let scope = self.current_caller();
            self.push_local_binding(scope, var.to_string(), ty);
        }
    }

    /// The node of the walk is in a function. Kotlin and Go: or in a lambda outside of all functions,
    /// `val PipeTest by testSuite { val pipe = Pipe(4) }`, `var open = func(path string) { .. }`.
    fn is_among_locals(&self) -> bool {
        let is_loose = || {
            let around = self.ancestors.iter().rev().skip(1).map(|(node, ..)| self.kind_of(*node));
            let mut around = around.skip_while(|kind| !matches!(*kind, "lambda_literal" | "anonymous_function" | "class_body" | "enum_class_body"));
            matches!(around.next(), Some("lambda_literal" | "anonymous_function"))
        };
        let is_in_literal = || self.ancestors.iter().rev().skip(1).any(|(node, ..)| self.kind_of(*node) == "func_literal");
        match self.language {
            _ if !self.active_fn_stack.is_empty() => true,
            Language::Kotlin => is_loose(),
            Language::Go => is_in_literal(),
            _ => false,
        }
    }

    /// `let path = path ?? home` keeps the type.
    fn bind_swift_local(&mut self, name: &str, ty: String, value: Option<Node<'t>>) {
        let keeps_type = ty.strip_prefix(VALUE_PATH) == Some(name) || ty.is_empty() && value.is_some_and(|value| is_value_of(self.text(value), name));
        if !keeps_type {
            self.bind_local(name, ty);
        }
    }

    /// C++, C#: `bind_local` for a variable that `decl` declares. With a second type for the name
    /// (another loop, an overload, the next `TEST(..)` of the file) each one holds on the lines of
    /// its block, and they stand behind each other. See `type_on_line`.
    fn bind_on_lines(&mut self, var: &str, ty: &str, decl: Node<'t>) {
        let mut scope = self.current_caller();
        let mut in_block = false;
        let mut block = decl;
        while let Some(outer) = self.parent_of(block) {
            block = outer;
            let kind = self.kind_of(block);
            // C#: a variable in the condition of an `if` holds after it too.
            let is_block = if self.language == Language::CSharp {
                matches!(
                    kind,
                    "block" | "method_declaration" | "constructor_declaration" | "local_function_statement"
                        | "lambda_expression" | "anonymous_method_expression" | "foreach_statement" | "for_statement"
                        | "using_statement" | "catch_clause" | "switch_section" | "switch_expression_arm"
                        | "operator_declaration" | "conversion_operator_declaration" | "indexer_declaration"
                        | "accessor_declaration" | "property_declaration"
                )
            } else {
                matches!(
                    kind,
                    "compound_statement" | "function_definition" | "lambda_expression" | "for_range_loop" | "for_statement"
                        | "if_statement" | "while_statement" | "switch_statement" | "catch_clause"
                )
            };
            if is_block {
                in_block = true;
                break;
            }
        }
        let lines = (decl.start_position().row + 1, block.end_position().row + 1);
        if scope == "<module>" {
            if !in_block {
                return self.bind_cpp_global(var.to_string(), ty);
            }
            // `FUZZ_TARGET(coins) { Coin coin; .. }`: the block belongs to no function.
            scope = CPP_LOOSE_BLOCK.to_string();
        }
        let bound = self.local_binding_index.get(&scope).and_then(|names| names.get(var)).copied();
        let Some(at) = bound else {
            // A variable of type `int` counts only where it hides another one.
            if !ty.is_empty() && is_ident(var) {
                self.binding_lines.insert(self.local_bindings.len(), lines);
                // The next `TEST(..)` of the file has the same name.
                let is_shared = scope == CPP_LOOSE_BLOCK
                    || self.repeated_fns.contains(&scope)
                    || is_c_macro_name(scope.rsplit_cc().next().unwrap_or(""));
                let ty = if is_shared { on_lines(lines, ty) } else { ty.to_string() };
                self.push_local_binding(scope, var.to_string(), ty);
            }
            return;
        };
        let known = &mut self.local_bindings[at].2;
        let ty = if ty.is_empty() { "@local" } else { ty };
        if !known.starts_with(NEXT_BINDING) {
            let Some(&(from, to)) = self.binding_lines.get(&at) else { return };
            if known == ty && from <= lines.0 && lines.1 <= to {
                return;
            }
            *known = on_lines((from, to), known);
        }
        push_on_lines(known, lines, "", ty);
    }

    /// `csharp_type_name`, for the type that a `using Group = Emby.SyncPlay.Group;` of the file stands for.
    fn csharp_type(&self, raw: &str) -> String {
        let ty = csharp_type_name(raw);
        if self.cs_type_aliases.is_empty() || ty.is_empty() {
            return ty;
        }
        // In `List<Group>` too.
        let is_word = |c: char| c.is_alphanumeric() || c == '_';
        let mut out = String::with_capacity(ty.len());
        for part in ty.split_inclusive(|c: char| !is_word(c)) {
            let word = part.trim_end_matches(|c: char| !is_word(c));
            let of = self.cs_type_aliases.get(word).map(|of| csharp_type_name(of)).filter(|of| !of.is_empty());
            out.push_str(of.as_deref().unwrap_or(word));
            out.push_str(&part[word.len()..]);
        }
        out
    }

    /// `ResiliencePipelineBuilderBase` for the `TBuilder` of a method or class with
    /// `where TBuilder : ResiliencePipelineBuilderBase` around `node`.
    fn csharp_type_at(&self, raw: &str, node: Node<'t>) -> String {
        let ty = self.csharp_type(raw);
        if !is_csharp_type_param(&ty) {
            return ty;
        }
        let mut at = node;
        while let Some(outer) = self.parent_of(at) {
            at = outer;
            if !matches!(
                self.kind_of(at),
                "method_declaration" | "local_function_statement" | "class_declaration" | "struct_declaration"
                    | "record_declaration" | "interface_declaration"
            ) {
                continue;
            }
            let mut cur = at.walk();
            for clause in at.named_children(&mut cur).filter(|c| self.kind_of(*c) == "type_parameter_constraints_clause") {
                let text = self.text(clause).trim();
                let Some((name, bound)) = text.trim_start_lit("where").split_once(':') else { continue };
                if name.trim() == ty {
                    // `class`, `new()` and `IDisposable` say nothing of its other members.
                    let bound = csharp_type_name(bound.split(", ").next().unwrap_or(bound));
                    return if bound.starts_with(|c: char| c.is_ascii_uppercase()) { bound } else { ty };
                }
            }
        }
        ty
    }

    /// The type of a C# variable that `decl` declares, or what it depends on (`csharp_value`).
    fn bind_csharp_local(&mut self, var: &str, ty: &str, decl: Node<'t>) {
        if !self.active_fn_stack.is_empty() {
            self.bind_on_lines(var, ty, decl);
        } else if !ty.starts_with('@') {
            self.bind_local(var, ty.to_string());
        }
    }

    /// A variable or function outside every function. `@local` when the file gives the name to two of
    /// different types: overloads, or one in another namespace. `ty` is empty for `int`.
    fn bind_cpp_global(&mut self, name: String, ty: &str) {
        if !is_ident(name.trim_end_matches("()")) {
            return;
        }
        let bound = self.local_binding_index.get("<module>").and_then(|names| names.get(&name)).copied();
        if let Some(at) = bound {
            if self.local_bindings[at].2 != ty {
                self.local_bindings[at].2 = "@local".to_string();
            }
        } else if ty.is_empty() {
            self.cpp_plain_globals.insert(name);
        } else {
            let ty = if self.cpp_plain_globals.contains(&name) { "@local" } else { ty };
            self.push_local_binding("<module>".to_string(), name, ty.to_string());
        }
    }

    /// `java_type_name`, and for a type variable what it extends: `A&B` for `T extends A<X> & B`.
    fn java_type(&self, ty: Node<'t>) -> String {
        let name = java_type_name(self.text(ty));
        let mut vars = self.java_type_vars.iter().rev();
        match vars.find(|(var, _, end)| *end > ty.start_byte() && *var == name) {
            Some((_, bounds, _)) => bounds.clone(),
            None => name,
        }
    }

    /// `cpp_value_type` where `at` is, without the names that stand for any type there.
    fn cpp_type(&self, raw: &str, at: Node<'t>) -> String {
        let ty = cpp_value_type(raw);
        let any = |name: &str| self.cpp_template_params.iter().any(|(param, end)| *end > at.start_byte() && *param == name);
        if self.cpp_template_params.is_empty() || !ty.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(any) {
            return ty;
        }
        // `std::vector<T>` is still a list.
        match ty.split_once('<') {
            Some((list, _)) if !any(list) => list.to_string(),
            _ => String::new(),
        }
    }

    /// The type that a C++ function gives: `Foo f()`, `auto f() -> Foo`.
    fn cpp_return_type(&self, ty: Node<'t>, mut declarator: Node<'t>) -> String {
        if self.text(ty).trim() != "auto" {
            return self.cpp_type(self.text(ty), declarator);
        }
        while self.kind_of(declarator) != "function_declarator" {
            let Some(inner) = declarator.child_by_field_id(self.ids.f_declarator) else { return String::new() };
            declarator = inner;
        }
        let mut cursor = declarator.walk();
        let after = declarator.named_children(&mut cursor).find(|n| self.kind_of(*n) == "trailing_return_type");
        let ty = after.and_then(|n| n.named_child(0)).map_or("", |ty| self.text(ty));
        if ty.starts_with("decltype") {
            return String::new();
        }
        self.cpp_type(ty, declarator)
    }

    /// Java: `var`, declared by `decl` with type text `ty`, is in scope until `scope` ends.
    fn note_java_local(&mut self, var: &'a str, ty: &str, extra_dims: usize, decl: Node, scope: Option<Node>) {
        let start = decl.start_byte();
        while self.java_locals.last().is_some_and(|l| l.2 <= start) {
            self.java_locals.pop();
        }
        if let Some(scope) = scope {
            let hint = crate::java_overload::hint_of_type(ty, extra_dims);
            self.java_locals.push((var, hint, scope.end_byte()));
        }
    }

    /// Ruby: a local outside every method holds until the block around it ends.
    fn note_ruby_local(&mut self, name: Node<'t>) {
        let is_block = |kind: &str| matches!(kind, "do_block" | "block" | "lambda" | "class" | "module" | "program");
        let block = self.ancestors.iter().rev().find(|(n, ..)| is_block(self.kind_of(*n)));
        let end = block.map_or(usize::MAX, |(n, ..)| n.end_byte());
        let known = self.ruby_locals.entry(self.text(name).trim()).or_default();
        *known = end.max(*known);
    }

    fn java_local_hint(&self, var: &str, at: usize) -> Option<&str> {
        self.java_locals.iter().rev().find(|l| l.2 > at && l.0 == var)?.1.as_deref()
    }

    /// The type at `at`, if it holds where the walk is.
    fn type_at_walk(&self, at: usize) -> Option<String> {
        let ty = &self.local_bindings[at].2;
        if !self.language.types_on_lines() {
            return Some(ty.clone());
        }
        let line = self.ancestors.last().map_or(0, |(node, ..)| node.start_position().row + 1);
        type_on_line(ty, line).map(str::to_string)
    }

    /// JS: whether the name already has a type that starts on the lines of this block.
    fn is_bound_in_js_block(&self, var: &str) -> bool {
        let scope = self.active_fn_stack.last().map_or("<module>", |s| s.as_str());
        let lines = self.js_lines_of(var);
        let scope = if lines.is_some() && scope == "<module>" { CPP_LOOSE_BLOCK } else { scope };
        let Some(&at) = self.local_binding_index.get(scope).and_then(|names| names.get(var)) else { return false };
        let known = &self.local_bindings[at].2;
        let own = self.fn_nodes.last().map(|(_, lines)| *lines).filter(|_| self.repeated_fns.contains(scope));
        let (from, to) = lines.or(own).unwrap_or(WHOLE_FUNCTION);
        match known.starts_with(NEXT_BINDING) {
            true => known.contains(&format!("{NEXT_BINDING}{from}-{to}:")),
            false => lines.is_none(),
        }
    }

    fn lookup_local_type(&self, var: &str) -> Option<String> {
        let cur = self
            .active_fn_stack
            .last()
            .map(|s| s.as_str())
            .unwrap_or("<module>");
        if let Some(ty) = self.local_binding_index.get(cur).and_then(|m| m.get(var)).and_then(|&at| self.type_at_walk(at)) {
            return Some(ty);
        }
        let mut parent = cur;
        while let Some((p, _)) = parent.rsplit_once_cc() {
            if let Some(ty) = self.local_binding_index.get(p).and_then(|m| m.get(var)).and_then(|&at| self.type_at_walk(at)) {
                return Some(ty);
            }
            parent = p;
        }
        let blocks = self.local_binding_index.get(CPP_LOOSE_BLOCK).filter(|_| self.language.is_js())?;
        self.type_at_walk(*blocks.get(var)?)
    }

    /// Go: whether an import of the file can have that name.
    fn is_go_package(&self, name: &str) -> bool {
        self.imports.iter().any(|import| match &import.alias {
            Some(alias) => alias == name,
            None => import.raw_module.split(['/', '.', '-']).any(|part| part == name),
        })
    }

    /// Go: `go_local`, or the variable of the package that stands above.
    fn go_variable(&self, name: &str, line: usize) -> Option<String> {
        self.go_local(name, line).or_else(|| {
            let at = *self.local_binding_index.get("<module>")?.get(name)?;
            Some(self.local_bindings[at].2.clone())
        })
    }

    /// Go: the type of the variable `name` of a function on `line`, empty when it is not known.
    fn go_local(&self, name: &str, line: usize) -> Option<String> {
        let scope = self.active_fn_stack.last().map_or(CPP_LOOSE_BLOCK, String::as_str);
        let known = self.local_binding_index.get(scope).and_then(|names| names.get(name));
        if let Some(ty) = known.and_then(|&at| self.binding_on_line(at, line)) {
            return Some(if says_type(ty) { ty.to_string() } else { String::new() });
        }
        let start = self.fn_nodes.first().map_or(0, |(_, (from, _))| *from);
        let mut untyped = self.untyped_locals.iter().rev().take_while(|(_, _, (from, _))| start <= *from);
        let hash = name_hash(name);
        untyped.any(|(other, _, (from, to))| *other == hash && *from <= line && line <= *to).then(String::new)
    }

    fn qualify(&self, name: &str) -> String {
        if self.scope_stack.is_empty() {
            name.to_string()
        } else {
            format!("{}::{}", self.scope_stack.join("::"), name)
        }
    }

    /// JS: the name of a test. In `function tests() { const open = ..; describe('a', () => { it('b', () => open()) }) }` it is
    /// below the function, whose locals it sees.
    fn js_test_name(&self, label: &str) -> String {
        let (Some(around), Some(&scopes)) = (self.active_fn_stack.last(), self.fn_scopes.last()) else { return self.qualify(label) };
        let mut full = around.clone();
        for part in self.scope_stack.iter().skip(scopes).map(String::as_str).chain([label]) {
            full.push_str("::");
            full.push_str(part);
        }
        full
    }

    fn doc_above(&self, start_line: usize) -> String {
        if start_line <= 1 {
            return String::new();
        }
        let mut docs: [&str; 4] = [""; 4];
        let mut n = 0usize;
        let mut idx = start_line - 2; // 0-based line above start_line
        for _ in 0..4 {
            let line = self.lines.get(idx).copied().unwrap_or("").trim();
            if line.starts_with("///")
                || line.starts_with("//")
                || line.starts_with('*')
                || line.starts_with("/**")
                || line.starts_with("*/")
                || line.starts_with('#')
            {
                let cleaned = line
                    .trim_start_lit("///")
                    .trim_start_lit("//")
                    .trim_start_lit("/**")
                    .trim_end_lit("*/")
                    .trim_start_matches('*')
                    .trim_start_matches('#')
                    .trim();
                if !cleaned.is_empty() {
                    docs[n] = cleaned;
                    n += 1;
                }
            } else {
                break;
            }
            if idx == 0 {
                break;
            }
            idx -= 1;
        }
        if n == 0 {
            return String::new();
        }
        let mut joined = String::with_capacity(
            docs[..n].iter().map(|s| s.len()).sum::<usize>() + n.saturating_sub(1),
        );
        for (i, part) in docs[..n].iter().rev().enumerate() {
            if i > 0 {
                joined.push(' ');
            }
            joined.push_str(part);
        }
        truncate_str(&joined, 220)
    }

    fn extract_signature(&self, node: Node) -> String {
        let raw = self.text(node);
        if self.language == Language::Python {
            // Capture the full Python header up to `body` (handles multi-line signatures like
            // `def _transport_for_url(\n    self, url: URL\n) -> BaseTransport:`)
            let collapsed = if let Some(body) = self.field(node, self.ids.f_body) {
                let hdr_len = body.start_byte().saturating_sub(node.start_byte());
                let raw_hdr = &raw[..hdr_len.min(raw.len())];
                let mut no_comments = String::with_capacity(raw_hdr.len());
                for (i, l) in raw_hdr.lines().enumerate() {
                    if i > 0 {
                        no_comments.push(' ');
                    }
                    no_comments.push_str(l.split('#').next().unwrap_or(l));
                }
                let trimmed = no_comments.trim().trim_end_matches(':').trim();
                collapse_whitespace(trimmed)
            } else if let Some(first_line) = raw.lines().next() {
                collapse_whitespace(first_line.trim_end_matches(':'))
            } else {
                String::new()
            };
            if collapsed.len() > 180 {
                if let Some(rt) = self.field(node, self.ids.f_return_type) {
                    let ret_txt = collapse_whitespace(self.text(rt));
                    if !ret_txt.is_empty() && ret_txt.len() <= 60 {
                        let suffix = format!(" -> {}", ret_txt);
                        let head_cap = 180usize.saturating_sub(suffix.len());
                        return format!("{}{}", truncate_str(&collapsed, head_cap), suffix);
                    }
                }
            }
            return truncate_str(&collapsed, 180);
        }
        // Cut at the AST `body` node when present rather than the first `{` (which can sit inside
        // Java/C# annotation arguments like `@SuppressWarnings({"unchecked"})`), then strip leading
        // annotations/attributes and comments so the signature always starts with the declaration.
        let hdr_raw = if let Some(body) = self.field(node, self.ids.f_body) {
            if body.start_byte() > node.start_byte() {
                let len = (body.start_byte() - node.start_byte()).min(raw.len());
                &raw[..len]
            } else {
                raw
            }
        } else {
            // `@Resource("a/{id}")` is before the header, not a part of it.
            let raw = &raw[after_annotations(raw)..];
            let mut cut = 0usize;
            for ch in raw.chars() {
                if ch == '{' {
                    break;
                }
                cut += ch.len_utf8();
                if cut > 600 {
                    break;
                }
            }
            &raw[..cut]
        };
        let cleaned = strip_leading_annotations_and_comments(hdr_raw);
        let mut cut = 0usize;
        for ch in cleaned.chars() {
            if ch == '{' {
                break;
            }
            cut += ch.len_utf8();
            if cut > 260 {
                break;
            }
        }
        let mut signature = collapse_and_truncate(&cleaned[..cut], usize::MAX, 180);
        // Much white space: cut before the length limit of the text.
        if cut > 260 && !signature.ends_with('…') && !cleaned[cut..].trim_start().starts_with('{') && !cleaned[cut..].trim().is_empty() {
            signature.push('…');
        }
        // The sign of a method without a body, see `interface::is_abstract`.
        if signature.ends_with('…') && self.kind_of(node) == "function_signature_item" {
            signature.push(';');
        }
        signature
    }

    /// The whole header of `node` when `signature` lost the end of its parameters or its return
    /// type to the length limit, or to a `{` inside the parameters. Python keeps its return type
    /// in the cut signature, and its calls are not matched by argument count.
    fn long_header(&self, node: Node, kind: SymbolKind, signature: &str) -> Option<Box<(usize, String)>> {
        let has_params = matches!(kind, SymbolKind::Function | SymbolKind::Method)
            || self.language == Language::Kotlin && kind == SymbolKind::Class;
        if !has_params
            || self.language == Language::Python
            || !header_is_cut(signature)
        {
            return None;
        }
        let raw = self.text(node);
        let raw = match self.field(node, self.ids.f_body) {
            Some(body) if body.start_byte() > node.start_byte() => {
                raw.get(..body.start_byte() - node.start_byte()).unwrap_or(raw)
            }
            _ => raw,
        };
        let header = whole_header(&strip_leading_annotations_and_comments(raw))?;
        Some(Box::new((signature.len(), header)))
    }
}

/// Whether a signature ends inside its parameters, or was cut in the return type after them.
fn header_is_cut(signature: &str) -> bool {
    let depth = signature.bytes().fold(0i32, |d, b| match b {
        b'(' => d + 1,
        b')' => d - 1,
        _ => d,
    });
    depth > 0 || (signature.trim_end_matches(';').ends_with('…') && !signature.rsplit(')').next().unwrap_or("").contains('='))
}

/// `raw` up to its body, with comments dropped and white space collapsed. None when it is longer
/// than any real header.
fn whole_header(raw: &str) -> Option<String> {
    const MAX: usize = 4096;
    let mut out = String::new();
    let mut depth = 0i32;
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if out.len() > MAX {
            return None;
        }
        match c {
            '/' if chars.peek() == Some(&'/') => {
                while chars.next().is_some_and(|c| c != '\n') {}
                out.push(' ');
            }
            '/' if chars.peek() == Some(&'*') => {
                let mut last = ' ';
                chars.next();
                while let Some(c) = chars.next() {
                    if last == '*' && c == '/' {
                        break;
                    }
                    last = c;
                }
                out.push(' ');
            }
            '"' => {
                out.push(c);
                while let Some(c) = chars.next() {
                    out.push(c);
                    match c {
                        '\\' => out.extend(chars.next()),
                        '"' => break,
                        _ => {}
                    }
                }
            }
            '{' if depth <= 0 => break,
            _ => {
                depth += matches!(c, '(' | '[' | '{') as i32 - matches!(c, ')' | ']' | '}') as i32;
                out.push(c);
            }
        }
    }
    (depth <= 0).then(|| out.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// Where the declaration starts after comments (`//...`, `/*...*/`) and Java, Kotlin, Swift, TS, C#
/// and Rust annotations or attributes (`@Override`, `@SuppressWarnings({"unchecked"})`, `#[...]`,
/// `[Attr(...)]`).
fn after_annotations(src: &str) -> usize {
    let b = src.as_bytes();
    let n = b.len();
    let mut i = 0usize;
    loop {
        while i < n && b[i].is_ascii_whitespace() {
            i += 1;
        }
        let end = after_comment(b, i);
        if end > i {
            i = end;
            continue;
        }
        match b.get(i) {
            Some(b'@') => {
                let start = i;
                i += 1;
                while i < n && (b[i].is_ascii_alphanumeric() || matches!(b[i], b'_' | b'$' | b'.' | b':')) {
                    i += 1;
                }
                // Don't strip internal ripgraph marker prefixes if ever passed in
                if i == start + 1 {
                    return start;
                }
                let arguments = i + b[i..].iter().take_while(|c| c.is_ascii_whitespace()).count();
                if b.get(arguments) == Some(&b'(') {
                    i = after_group(b, arguments);
                }
            }
            Some(b'#') if b.get(i + 1) == Some(&b'[') => i = after_group(b, i + 1),
            Some(b'[') => i = after_group(b, i),
            _ => return i,
        }
    }
}

/// The end of the comment that starts at `i`, or `i`.
fn after_comment(b: &[u8], i: usize) -> usize {
    let rest = &b[i..];
    if rest.starts_with(b"//") {
        i + rest.iter().position(|c| *c == b'\n').unwrap_or(rest.len())
    } else if rest.starts_with(b"/*") {
        i + rest[2..].windows(2).position(|w| w == b"*/").map_or(rest.len(), |at| at + 4)
    } else {
        i
    }
}

/// The end of the `(..)` or `[..]` that starts at `i`. Brackets in strings and comments do not count.
fn after_group(b: &[u8], mut i: usize) -> usize {
    let (open, close) = (b[i], if b[i] == b'(' { b')' } else { b']' });
    let mut depth = 0i32;
    let mut quote: Option<u8> = None;
    while i < b.len() {
        let c = b[i];
        if quote.is_some() {
            if c == b'\\' {
                i += 1;
            } else if quote == Some(c) {
                quote = None;
            }
        } else if c == b'"' || c == b'\'' {
            quote = Some(c);
        } else if c == b'/' && after_comment(b, i) > i {
            i = after_comment(b, i);
            continue;
        } else if c == open {
            depth += 1;
        } else if c == close {
            depth -= 1;
            if depth <= 0 {
                return i + 1;
            }
        }
        i += 1;
    }
    b.len()
}

/// `src` without what is before the declaration (`after_annotations`) and without inline `//`
/// comments.
fn strip_leading_annotations_and_comments(src: &str) -> String {
    let i = after_annotations(src);
    let rest = &src[i..];
    if !rest.contains("//") && !rest.contains("/*") {
        return rest.to_string();
    }
    let mut out = String::with_capacity(rest.len());
    let rb = rest.as_bytes();
    let rn = rb.len();
    let mut j = 0usize;
    let mut quote: Option<u8> = None;
    while j < rn {
        let c = rb[j];
        if let Some(q) = quote {
            out.push(c as char);
            if c == b'\\' && j + 1 < rn {
                out.push(rb[j + 1] as char);
                j += 2;
                continue;
            }
            if c == q {
                quote = None;
            }
            j += 1;
            continue;
        }
        if c == b'"' || c == b'\'' {
            quote = Some(c);
            out.push(c as char);
            j += 1;
            continue;
        }
        if j + 1 < rn && c == b'/' && rb[j + 1] == b'/' {
            while j < rn && rb[j] != b'\n' {
                j += 1;
            }
            out.push(' ');
            continue;
        }
        if j + 1 < rn && c == b'/' && rb[j + 1] == b'*' {
            j += 2;
            while j + 1 < rn && !(rb[j] == b'*' && rb[j + 1] == b'/') {
                j += 1;
            }
            j = (j + 2).min(rn);
            out.push(' ');
            continue;
        }
        if let Some(ch) = rest[j..].chars().next() {
            out.push(ch);
            j += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

enum WalkEvent<'tree> {
    Enter(Node<'tree>, usize, usize, usize),
    Exit {
        pushed_fn: bool,
        pushed_scope: bool,
        entered_test_mod: bool,
        entered_type_checking: bool,
        entered_ambient: bool,
        entered_ts_type: bool,
        entered_ts_decorated_class: bool,
        entered_anon_class: bool,
        entered_interface: bool,
        nested_span_idx: Option<usize>,
    },
}

#[inline]
fn push_children_cursor<'t>(
    node: Node<'t>,
    depth: usize,
    record_siblings: bool,
    ids: &LangTables,
    cursor: &mut tree_sitter::TreeCursor<'t>,
    stack: &mut Vec<WalkEvent<'t>>,
    sibling_arena: &mut Vec<Node<'t>>,
) -> usize {
    let count = node.child_count();
    if count == 0 {
        return sibling_arena.len();
    }
    cursor.reset(node);
    if !cursor.goto_first_child() {
        return sibling_arena.len();
    }
    let sib_start = sibling_arena.len();
    let stack_base = stack.len();
    let mut i = 0usize;
    loop {
        let ch = cursor.node();
        if record_siblings {
            sibling_arena.push(ch);
        }
        // A leaf of a kind that no rule reads is not entered.
        if ch.child_count() > 0 || ch.is_named() && ids.kind_flags(ch.kind_id()) != 0 {
            stack.push(WalkEvent::Enter(ch, depth + 1, sib_start, i));
        }
        i += 1;
        if i == count as usize || !cursor.goto_next_sibling() {
            break;
        }
    }
    stack[stack_base..].reverse();
    sibling_arena.len()
}

/// The declarations with a syntax error that belong in this node, between its own children.
fn push_broken<'t>(node: Node<'t>, depth: usize, before: usize, stack: &mut Vec<WalkEvent<'t>>, ctx: &mut ExtractCtx<'_, 't>) {
    if ctx.broken.is_empty() {
        return;
    }
    if let Some(nodes) = ctx.broken.remove(&node.id()) {
        stack.extend(nodes.into_iter().map(|n| WalkEvent::Enter(n, depth + 1, 0, 0)));
        // The last one is entered first.
        stack[before..].sort_by_key(|event| match event {
            WalkEvent::Enter(n, ..) => std::cmp::Reverse(n.start_byte()),
            WalkEvent::Exit { .. } => std::cmp::Reverse(0),
        });
    }
}

fn walk_node<'a, 't>(root: Node<'t>, ctx: &mut ExtractCtx<'a, 't>) {
    let mut stack: Vec<WalkEvent<'t>> = Vec::with_capacity(64);
    let mut cursor = root.walk();
    let record_siblings = matches!(
        ctx.language,
        Language::Rust | Language::TypeScript | Language::Tsx
    );
    stack.push(WalkEvent::Enter(root, 0, 0, 0));

    while let Some(ev) = stack.pop() {
        let (node, depth, sib_start, child_idx) = match ev {
            WalkEvent::Enter(n, d, ss, ci) => (n, d, ss, ci),
            WalkEvent::Exit {
                pushed_fn,
                pushed_scope,
                entered_test_mod,
                entered_type_checking,
                entered_ambient,
                entered_ts_type,
                entered_ts_decorated_class,
                entered_anon_class,
                entered_interface,
                nested_span_idx,
            } => {
                if let Some(span_idx) = nested_span_idx {
                    if let Some(span) = ctx.nested_spans.get_mut(span_idx) {
                        span.sym_end = ctx.symbols.len();
                        span.call_end = ctx.calls.len();
                        span.bind_end = ctx.local_bindings.len();
                    }
                }
                if pushed_fn {
                    ctx.active_fn_stack.pop();
                    ctx.fn_scopes.pop();
                    ctx.fn_nodes.pop();
                }
                if pushed_scope {
                    ctx.scope_stack.pop();
                    ctx.scope_is_namespace.pop();
                }
                if entered_test_mod {
                    ctx.in_test_depth = ctx.in_test_depth.saturating_sub(1);
                }
                if entered_type_checking {
                    ctx.in_type_checking_depth = ctx.in_type_checking_depth.saturating_sub(1);
                }
                if entered_ambient {
                    ctx.in_ambient_depth = ctx.in_ambient_depth.saturating_sub(1);
                }
                if entered_ts_type {
                    ctx.in_ts_type_depth = ctx.in_ts_type_depth.saturating_sub(1);
                }
                if entered_ts_decorated_class {
                    ctx.ts_decorated_class_depth = ctx.ts_decorated_class_depth.saturating_sub(1);
                }
                if entered_anon_class {
                    ctx.in_anon_class_depth = ctx.in_anon_class_depth.saturating_sub(1);
                    ctx.java_anon_types.pop();
                }
                if entered_interface {
                    ctx.in_interface_depth = ctx.in_interface_depth.saturating_sub(1);
                }
                continue;
            }
        };
        ctx.ancestors.truncate(depth);
        if record_siblings {
            let parent_sib_end = if depth > 0 {
                ctx.ancestors[depth - 1].3
            } else {
                0
            };
            ctx.sibling_arena.truncate(parent_sib_end);
        }
        let anc_idx = ctx.ancestors.len();
        ctx.ancestors
            .push((node, sib_start, child_idx, ctx.sibling_arena.len()));

        if !node.is_named() {
            let sib_end = push_children_cursor(
                node,
                depth,
                record_siblings,
                ctx.ids,
                &mut cursor,
                &mut stack,
                &mut ctx.sibling_arena,
            );
            ctx.ancestors[anc_idx].3 = sib_end;
            continue;
        }

        let kid = node.kind_id();
        let kf = ctx.ids.kind_flags(kid);
        if kf == 0 {
            let before = stack.len();
            let sib_end = push_children_cursor(
                node,
                depth,
                record_siblings,
                ctx.ids,
                &mut cursor,
                &mut stack,
                &mut ctx.sibling_arena,
            );
            ctx.ancestors[anc_idx].3 = sib_end;
            push_broken(node, depth, before, &mut stack, ctx);
            continue;
        }
        if kf == KF_TS_IDENT {
            if ctx.in_ts_type_depth == 0 {
                let id_txt = ctx.text(node).trim();
                if is_ident(id_txt) {
                    ctx.ts_value_idents.insert(id_txt);
                }
            }
            if node.child_count() > 0 {
                let sib_end = push_children_cursor(
                    node,
                    depth,
                    record_siblings,
                    ctx.ids,
                    &mut cursor,
                    &mut stack,
                    &mut ctx.sibling_arena,
                );
                ctx.ancestors[anc_idx].3 = sib_end;
            }
            continue;
        }

        let kind = ctx.ids.kind_name(kid);

    // 1. Capture route / event string literals (prod code only, never import/export specifiers)
    if (kf & KF_LITERAL) != 0 && !ctx.file_is_test && ctx.in_test_depth == 0 {
        let raw = ctx.text(node).trim_matches(|c| c == '"' || c == '\'' || c == '`');
        if is_interesting_literal(raw) && !is_inside_import_or_export(node, ctx) {
            ctx.literals
                .push((raw.to_string(), node.start_position().row + 1));
        }
    }

    // 2. Capture imports
    if (kf & KF_IMPORT) != 0 {
    match (ctx.language, kind) {
        (Language::TypeScript | Language::Tsx | Language::JavaScript, "import_statement" | "export_statement") => {
            extract_js_import(node, ctx);
        }
        (
            Language::JavaScript,
            "variable_declarator" | "assignment_expression" | "call_expression",
        )
        | (Language::TypeScript | Language::Tsx, "variable_declarator") => {
            extract_js_cjs_import_export(node, kind, ctx);
        }
        (Language::Python, "import_statement" | "import_from_statement") => {
            extract_py_import(node, ctx);
        }
        (Language::Python, "assignment") => {
            extract_py_dynamic_imports(node, ctx);
        }
        (Language::Rust, "use_declaration") => {
            extract_rust_use(node, ctx);
        }
        (Language::Rust, "mod_item") => {
            // `mod foo;` / `pub mod foo;` declares an external module file (`foo.rs` or `foo/mod.rs`).
            // Tag with `__rust_mod__` so `resolver` emits `mod_decl:` Imports (kept for PageRank/UI,
            // excluded from `cycles` so `lib.rs` `mod` trees + `use crate::...` don't form fake SCCs).
            if node.child_by_field_id(ctx.ids.f_body).is_none() {
                if let Some(name_node) = node.child_by_field_id(ctx.ids.f_name) {
                    let mod_name = ctx.text(name_node).trim().to_string();
                    if !mod_name.is_empty() {
                        ctx.imports.push(ParsedImport {
                            raw_module: mod_name.clone(),
                            imported_name: Some("__rust_mod__".to_string()),
                            alias: Some(mod_name),
                            line: node.start_position().row + 1,
                        });
                    }
                }
            } else if let Some(name) = node.child_by_field_id(ctx.ids.f_name) {
                let name = ctx.text(name).trim();
                ctx.rust_inline_mods.insert(name);
                // `mod prelude { .. }`: a module of the file itself.
                ctx.imports.push(ParsedImport {
                    raw_module: "self".to_string(),
                    imported_name: Some("__rust_mod__".to_string()),
                    alias: Some(name.to_string()),
                    line: node.start_position().row + 1,
                });
            }
        }
        (Language::Go, "import_spec") => {
            extract_go_import(node, ctx);
        }
        (Language::Go, "package_clause") => {
            if ctx.file_is_test && ctx.text(node).trim_end().ends_with("_test") {
                ctx.field_types.push((GO_OUTSIDE_TEST.to_string(), String::new(), String::new()));
            }
            if node.named_child(0).is_some_and(|name| ctx.text(name) == "main") {
                ctx.field_types.push((GO_MAIN.to_string(), String::new(), String::new()));
            }
            if let Some(condition) = crate::go_builds::written_condition(&ctx.source[..node.start_byte()]) {
                ctx.field_types.push((GO_BUILD.to_string(), String::new(), condition.to_string()));
            }
        }
        // The file's namespace, for `impact` to tell which files see its types.
        (Language::CSharp, "namespace_declaration" | "file_scoped_namespace_declaration") => {
            if let Some(n) = node.child_by_field_name("name") {
                let ns = ctx.text(n).trim();
                if !ns.is_empty() {
                    ctx.imports.push(ParsedImport {
                        raw_module: format!("__cs_namespace__:{ns}"),
                        imported_name: None,
                        alias: None,
                        line: node.start_position().row + 1,
                    });
                }
            }
        }
        (Language::CSharp, "using_directive") => {
            let txt = ctx.text(node).trim();
            let module = txt
                .trim_start_lit("using")
                .trim()
                .trim_end_matches(';')
                .trim();
            // `using Scenario = Polly.Specs.Helpers.PolicyExtensionsAsync.ExceptionAndOrCancellationScenario;`
            if let Some((alias, target)) = module.split_once('=') {
                let (alias, target) = (alias.trim(), target.trim());
                if is_ident(alias) {
                    ctx.cs_type_aliases.insert(alias.to_string(), target.to_string());
                    let of = csharp_type_name(target);
                    if !of.is_empty() && of != alias {
                        ctx.field_types.push((alias.to_string(), "=".to_string(), of));
                    }
                }
            }
            if !module.is_empty() {
                ctx.imports.push(ParsedImport {
                    raw_module: module.to_string(),
                    imported_name: None,
                    alias: None,
                    line: node.start_position().row + 1,
                });
            }
        }
        (Language::Java, "import_declaration") => {
            let txt = ctx.text(node).trim();
            let module = txt
                .trim_start_lit("import")
                .trim()
                .trim_start_lit("static")
                .trim()
                .trim_end_matches(';')
                .trim();
            if !module.is_empty() {
                let short = module.rsplit('.').next().map(|s| s.to_string());
                ctx.imports.push(ParsedImport {
                    raw_module: module.to_string(),
                    imported_name: short,
                    alias: None,
                    line: node.start_position().row + 1,
                });
            }
        }
        (Language::C | Language::Cpp, "preproc_include") => {
            if let Some(p) = node.child_by_field_id(ctx.ids.f_path) {
                let raw = ctx
                    .text(p)
                    .trim()
                    .trim_matches('"')
                    .trim_start_matches('<')
                    .trim_end_matches('>')
                    .to_string();
                if !raw.is_empty() {
                    ctx.imports.push(ParsedImport {
                        raw_module: raw,
                        imported_name: None,
                        alias: None,
                        line: node.start_position().row + 1,
                    });
                }
            }
        }
        (Language::Ruby, "call") => {
            if let Some(m) = node.child_by_field_id(ctx.ids.f_method) {
                let mn = ctx.text(m).trim();
                if mn == "require" || mn == "require_relative" {
                    if let Some(args) = node.child_by_field_id(ctx.ids.f_arguments) {
                        let raw = ctx
                            .text(args)
                            .trim()
                            .trim_matches(|c| c == '(' || c == ')' || c == '\'' || c == '"')
                            .trim()
                            .to_string();
                        if !raw.is_empty() {
                            ctx.imports.push(ParsedImport {
                                raw_module: raw,
                                imported_name: None,
                                alias: None,
                                line: node.start_position().row + 1,
                            });
                        }
                    }
                }
            }
        }
        // The file's namespace, as a pseudo-import the resolver reads to find the file a
        // `use A\B\C` names, wherever its folder is (`Illuminate\Support\Collection` lives in
        // `Collections/`). Never resolved as an import, so it adds no edge.
        (Language::Php, "namespace_definition") => {
            if let Some(n) = node.child_by_field_id(ctx.ids.f_name) {
                let ns = ctx.text(n).trim().trim_start_matches('\\').replace('\\', "/");
                if !ns.is_empty() {
                    ctx.imports.push(ParsedImport {
                        raw_module: format!("__php_ns__:{}", ns),
                        imported_name: None,
                        alias: None,
                        line: node.start_position().row + 1,
                    });
                }
            }
        }
        (Language::Php, "namespace_use_declaration") => {
            let txt = ctx
                .text(node)
                .trim()
                .trim_start_lit("use")
                .trim()
                .trim_end_matches(';')
                .trim();
            let kind_of = |text: &str| ["function ", "const "].into_iter().find(|kind| text.starts_with(kind)).unwrap_or("");
            let kind = kind_of(txt);
            // `use function A\{one, two as other};`
            let (group, names) = txt[kind.len()..].split_once('{').unwrap_or(("", &txt[kind.len()..]));
            for part in names.trim_end_matches('}').split(',') {
                let p = part.trim();
                if p.is_empty() {
                    continue;
                }
                let (path_part, alias) = if let Some((a, b)) = p.split_once(" as ") {
                    (a.trim(), Some(b.trim().to_string()))
                } else {
                    (p, None)
                };
                let own_kind = kind_of(path_part);
                let path = format!("{}{}", group.trim(), path_part[own_kind.len()..].trim());
                let norm = path.trim_start_matches('\\').replace('\\', "/");
                let short = norm.rsplit('/').next().map(|s| s.to_string());
                if !norm.is_empty() {
                    ctx.imports.push(ParsedImport {
                        raw_module: format!("{kind}{own_kind}{norm}"),
                        imported_name: short,
                        alias,
                        line: node.start_position().row + 1,
                    });
                }
            }
        }
        (Language::Kotlin, "package_header") => {
            let mut cur = node.walk();
            for ch in node.named_children(&mut cur) {
                if matches!(ctx.kind_of(ch), "qualified_identifier" | "identifier") {
                    let pkg = ctx.text(ch).trim();
                    if !pkg.is_empty() {
                        ctx.imports.push(ParsedImport {
                            raw_module: format!("__kt_package__:{}", pkg),
                            imported_name: None,
                            alias: None,
                            line: node.start_position().row + 1,
                        });
                    }
                    break;
                }
            }
        }
        (Language::Kotlin, "import") => {
            let txt = ctx
                .text(node)
                .trim()
                .trim_start_lit("import")
                .trim()
                .trim_end_matches(';')
                .trim();
            if !txt.is_empty() {
                let (path_part, alias) = if let Some((a, b)) = txt.split_once(" as ") {
                    (a.trim(), Some(b.trim().to_string()))
                } else {
                    (txt, None)
                };
                if let Some(prefix) = path_part.strip_suffix(".*") {
                    ctx.imports.push(ParsedImport {
                        raw_module: prefix.trim().to_string(),
                        imported_name: Some("*".to_string()),
                        alias: None,
                        line: node.start_position().row + 1,
                    });
                } else {
                    let short = path_part.rsplit('.').next().map(|s| s.to_string());
                    ctx.imports.push(ParsedImport {
                        raw_module: path_part.to_string(),
                        imported_name: short,
                        alias,
                        line: node.start_position().row + 1,
                    });
                }
            }
        }
        (Language::Swift, "import_declaration") => {
            let txt = ctx.text(node).trim();
            if let Some(idx) = txt.find("import ") {
                let rest = txt[idx + 7..].trim();
                let tokens: Vec<&str> = rest.split_whitespace().collect();
                let mod_tok = if tokens.len() >= 2
                    && matches!(
                        tokens[0],
                        "typealias" | "struct" | "class" | "enum" | "protocol" | "let" | "var" | "func"
                    )
                {
                    tokens[1]
                } else {
                    tokens.first().copied().unwrap_or("")
                };
                let mod_root = mod_tok.split('.').next().unwrap_or("").trim();
                if is_ident(mod_root) {
                    ctx.imports.push(ParsedImport {
                        raw_module: mod_root.to_string(),
                        imported_name: None,
                        alias: None,
                        line: node.start_position().row + 1,
                    });
                }
            }
        }
        _ => {}
    }
    }

    // 3. Capture local type / constructor bindings & struct/class field types
    if (kf & KF_LOCAL_BIND) != 0 {
        extract_local_binding(node, kind, ctx);
    }
    if (kf & KF_FIELD_TYPE) != 0 {
        extract_field_type(node, kind, ctx);
    }

    // 4. Capture calls & cross-language type/struct/enum/component/action references
    if (kf & KF_CALL) != 0 {
        let before = ctx.calls.len();
        extract_call(node, kind, ctx, &mut cursor);
        for i in before..ctx.calls.len() {
            let own_name = ctx.active_fn_stack.last().map(|name| name.rsplit_once_cc().map_or(name.as_str(), |(_, name)| name));
            if own_name == Some(&ctx.calls[i].callee_name) && ctx.always_calls(node, &ctx.calls[i].callee_name) && !ctx.is_template_step(node) {
                let labels = ctx.calls[i].labels.take().map_or(String::new(), |labels| format!(":{labels}"));
                ctx.calls[i].labels = Some(format!("{NOT_ITSELF}{labels}").into());
                if ctx.language == Language::Rust && ctx.calls[i].receiver.as_deref() == Some("self") {
                    if let Some(class) = ctx.scope_stack.last().cloned() {
                        ctx.field_types.push((class, format!("{RUST_OWN}{}", ctx.calls[i].callee_name), "@own".to_string()));
                    }
                }
            }
            if matches!(ctx.calls[i].receiver.as_deref(), Some("super" | "parent")) {
                if let Some(base) = anonymous_class_base(node, ctx) {
                    ctx.calls[i].receiver = Some(format!("super@{base}"));
                }
            }
        }
    }
    if (kf & (KF_TYPE_REF | KF_LANG_EXTRA)) != 0 {
    match ctx.language {
        Language::Rust => {
            if (kf & KF_TYPE_REF) != 0 {
                extract_rust_type_ref(node, kind, ctx);
            }
            if (kf & KF_LANG_EXTRA) != 0 && kind == "macro_invocation" {
                // Capture GPUI-style `actions!(namespace, [OpenNote, CloseTab, ...])` macro definitions
                if ctx.active_fn_stack.is_empty() && extract_rust_actions_macro(node, ctx) {
                    continue;
                }
                // Re-parse Rust item-wrapper macros (`cfg_coop! { ... }`, `cfg_rt! { ... }`, `pin_project! { ... }`)
                // as real Rust AST items so wrapped functions/structs/impls (e.g. Tokio's `poll_proceed`) are indexed
                // with exact original file line numbers!
                if ctx.active_fn_stack.is_empty()
                    && ctx.macro_depth < 3
                    && try_reparse_rust_item_macro(node, ctx)
                {
                    continue;
                }
                extract_rust_macro_calls(node, ctx);
            }
        }
        Language::TypeScript | Language::Tsx | Language::JavaScript => {
            if (kf & KF_TYPE_REF) != 0 {
                extract_ts_type_ref(node, kind, ctx);
            }
            if (kf & KF_LANG_EXTRA) != 0 {
            if matches!(kind, "jsx_opening_element" | "jsx_self_closing_element") {
                extract_ts_jsx_call(node, ctx);
            }
            if kind == "member_expression" {
                extract_ts_property_read(node, ctx);
            } else if kind == "variable_declarator" {
                extract_ts_destructured_property_reads(node, ctx);
            }
            if matches!(
                kind,
                "call_expression"
                    | "arrow_function"
                    | "new_expression"
                    | "pair"
                    | "object"
                    | "array"
                    | "decorator"
                    | "jsx_attribute"
                    | "variable_declarator"
                    | "assignment_expression"
                    | "return_statement"
                    | "public_field_definition"
                    | "field_definition"
            ) {
                extract_ts_value_ref(node, kind, ctx, &mut cursor);
            }
            if kind == "object" {
                note_ts_members(node, ctx);
            }
            if kind == "type_alias_declaration" {
                // `type Editor = InstanceType<typeof App>`
                let of = node.child_by_field_id(ctx.ids.f_value).and_then(|ty| ts_named_type(ty, ctx)).filter(|of| is_ident(of));
                if let Some((name, of)) = node.child_by_field_id(ctx.ids.f_name).zip(of) {
                    ctx.field_types.push((ctx.text(name).to_string(), "=".to_string(), of));
                }
            }
            if !ctx.active_fn_stack.is_empty() {
                if kind == "variable_declarator" {
                    if let (Some(name_node), Some(val_node)) = (
                        ctx.field(node, ctx.ids.f_name),
                        ctx.field(node, ctx.ids.f_value),
                    ) {
                        if name_node.kind_id() == ctx.ids.k_identifier {
                            let vn = ctx.text(name_node).trim();
                            let unwrapped = ts_unwrap_parens(val_node);
                            if is_ident(vn)
                                && matches!(
                                    ctx.kind_of(unwrapped),
                                    "object" | "array" | "call_expression"
                                )
                            {
                                let mut idents = Vec::new();
                                collect_ts_returned_idents(unwrapped, ctx, 0, &mut idents);
                                if !idents.is_empty() {
                                    let owner = ctx.current_caller();
                                    ctx.local_obj_return_idents
                                        .insert((owner, vn.to_string()), idents);
                                }
                            }
                        }
                    }
                } else if kind == "return_statement" {
                    let owner = ctx.current_caller();
                    let mut idents = Vec::new();
                    for ch in node.named_children(&mut cursor) {
                        collect_ts_returned_idents(ch, ctx, 0, &mut idents);
                    }
                    for id in idents {
                        if let Some(nested_ids) =
                            ctx.local_obj_return_idents.get(&(owner.clone(), id.clone())).cloned()
                        {
                            for nid in nested_ids {
                                ctx.returned_idents.insert((owner.clone(), nid));
                            }
                        }
                        ctx.returned_idents.insert((owner.clone(), id));
                    }
                } else if kind == "call_expression" {
                    if let Some(callee) = ctx.field(node, ctx.ids.f_function) {
                        let callee_txt = ctx.text(callee).trim();
                        let desc_idx = match callee_txt {
                            "Object.defineProperty" => Some(2usize),
                            "Object.defineProperties" => Some(1usize),
                            _ => None,
                        };
                        if let Some(idx) = desc_idx {
                            if let Some(desc) = ctx
                                .field(node, ctx.ids.f_arguments)
                                .and_then(|a| a.named_child(idx as u32))
                            {
                                let mut idents = Vec::new();
                                collect_ts_returned_idents(desc, ctx, 0, &mut idents);
                                for id in idents {
                                    for enclosing in &ctx.active_fn_stack {
                                        ctx.returned_idents.insert((enclosing.clone(), id.clone()));
                                    }
                                }
                            }
                        }
                    }
                }
            } else if kind == "variable_declarator" {
                let held = ctx.field(node, ctx.ids.f_value).filter(|value| ctx.kind_of(*value) == "member_expression");
                if let (Some(name), Some(class)) = (ctx.field(node, ctx.ids.f_name), held.and_then(|value| js_prototype_of(value, ctx))) {
                    ctx.js_prototypes.insert(ctx.text(name).trim(), class);
                }
            }
            }
        }
        Language::Python => {
            if (kf & KF_TYPE_REF) != 0 {
                extract_py_type_ref(node, kind, ctx);
            }
            if (kf & KF_LANG_EXTRA) != 0 {
            if kind == "attribute" {
                extract_py_property_read(node, ctx);
            } else if kind == "decorator" {
                extract_py_decorator_call(node, ctx);
            }
            if ctx.in_type_checking_depth == 0
                && matches!(
                    kind,
                    "call"
                        | "return_statement"
                        | "yield"
                        | "assignment"
                        | "pair"
                        | "list"
                        | "tuple"
                        | "set"
                        | "default_parameter"
                        | "typed_default_parameter"
                        | "comparison_operator"
                )
            {
                extract_py_value_ref(node, kind, ctx, &mut cursor);
                if !ctx.py_inner.is_empty() {
                    note_py_handed_out(node, kind, ctx);
                }
            }
            }
        }
        Language::Go => {
            if (kf & KF_TYPE_REF) != 0 {
                extract_go_type_ref(node, kind, ctx);
            }
        }
        Language::C | Language::Cpp => extract_c_macro_calls(node, ctx),
        _ => {}
    }
    }

    // 5. Track Rust inline `#[cfg(test)] mod tests { ... }` and `#[cfg(test)] impl ...` blocks,
    //    Python `if TYPE_CHECKING:` blocks, and TS `declare ...` / type-only / decorated-class blocks.
    let mut entered_test_mod = false;
    let mut entered_type_checking = false;
    let mut entered_ambient = false;
    let mut entered_ts_type = false;
    let mut entered_ts_decorated_class = false;
    let mut entered_anon_class = false;
    let mut entered_interface = false;
    if (kf & (KF_CONTEXT | KF_TS_IDENT | KF_TS_TYPE_IDENT)) != 0 {
    if ctx.language == Language::Java && kind == "object_creation_expression" {
        // Anonymous class body (`new Runnable() { public void run() {} }`):
        // Keep a distinct outline owner without stealing calls from the enclosing method.
        let mut cur = node.walk();
        if node
            .named_children(&mut cur)
            .any(|ch| ctx.kind_of(ch) == "class_body")
        {
            ctx.in_anon_class_depth += 1;
            entered_anon_class = true;
            let ty = node
                .child_by_field_id(ctx.ids.f_type)
                .map(|t| clean_java_csharp_type_name(ctx.text(t)))
                .unwrap_or_default();
            let ty = ty.rsplit('.').next().unwrap_or("").to_string();
            let mut cur = node.walk();
            let body = node.named_children(&mut cur).find(|ch| ctx.kind_of(*ch) == "class_body");
            let (s, e) = body.map_or((0, 0), |b| (b.start_byte(), b.end_byte()));
            ctx.java_anon_types.push((ty, s, e));
        }
    } else if ctx.language == Language::Rust
        && ((kind == "mod_item" && ctx.field(node, ctx.ids.f_body).is_some())
            || kind == "impl_item")
        && has_rust_cfg_test_attr(node, ctx)
    {
        ctx.in_test_depth += 1;
        entered_test_mod = true;
    } else if ctx.language == Language::Python && kind == "if_statement" {
        if let Some(cond) = ctx.field(node, ctx.ids.f_condition) {
            let ct = ctx.text(cond).trim();
            if ct == "TYPE_CHECKING" || ct.ends_with(".TYPE_CHECKING") {
                ctx.in_type_checking_depth += 1;
                entered_type_checking = true;
            }
        }
    } else if matches!(
        ctx.language,
        Language::TypeScript | Language::Tsx | Language::JavaScript
    ) {
        if kind == "ambient_declaration" {
            ctx.in_ambient_depth += 1;
            entered_ambient = true;
        }
        if matches!(ctx.language, Language::TypeScript | Language::Tsx) {
            // Record runtime value identifiers (outside imports, re-exports, and type-only AST subtrees)
            if (kf & KF_TS_IDENT) != 0 && ctx.in_ts_type_depth == 0 {
                let id_txt = ctx.text(node).trim();
                if is_ident(id_txt) {
                    ctx.ts_value_idents.insert(id_txt);
                }
            }
            // Under `emitDecoratorMetadata`, constructor/member parameter types on a decorated class
            // remain runtime imports; record `type_identifier`s inside decorated classes.
            if (kf & KF_TS_TYPE_IDENT) != 0 && ctx.ts_decorated_class_depth > 0 {
                let id_txt = ctx.text(node).trim();
                if is_ident(id_txt) {
                    ctx.ts_decorated_param_types.insert(id_txt);
                }
            }
            let is_type_only_subtree = (kf & KF_CONTEXT) != 0
                && (matches!(
                    kind,
                    "import_statement"
                        | "type_annotation"
                        | "type_arguments"
                        | "type_parameters"
                        | "implements_clause"
                        | "extends_type_clause"
                        | "interface_declaration"
                        | "type_alias_declaration"
                        | "ambient_declaration"
                ) || (kind == "export_statement"
                    && (ctx.field(node, ctx.ids.f_source).is_some()
                        || ctx.text(node).trim_start().starts_with("export type "))));
            if is_type_only_subtree {
                ctx.in_ts_type_depth += 1;
                entered_ts_type = true;
            }
            if matches!(kind, "class_declaration" | "abstract_class_declaration") {
                let k_deco = ctx.ids.k_decorator;
                let has_deco = |n: Node| {
                    let mut c = n.walk();
                    let found = n.children(&mut c).any(|ch| ch.kind_id() == k_deco);
                    found
                };
                let class_has_deco = has_deco(node)
                    || ctx
                        .parent_of(node)
                        .filter(|p| p.kind_id() == ctx.ids.k_export_statement)
                        .map(has_deco)
                        .unwrap_or(false);
                if class_has_deco {
                    ctx.ts_decorated_class_depth += 1;
                    entered_ts_decorated_class = true;
                }
            }
        }
    }
    }

    // 6. Capture symbols and manage lexical scopes
    let mut pushed_scope = false;
    let mut pushed_fn = false;
    let mut nested_span_idx: Option<usize> = None;

    if (kf & KF_SYMBOL) != 0 {
    let skip_extract_sym = (kind == "call_expression"
        && matches!(
            ctx.language,
            Language::TypeScript | Language::Tsx | Language::JavaScript
        ))
        || (kind == "impl_item" && ctx.language == Language::Rust)
        || (kind == "assignment"
            && ctx.language == Language::Python
            && (!ctx.scope_stack.is_empty() || !ctx.active_fn_stack.is_empty()));
    if let Some((sym, enters_scope, is_callable)) = if skip_extract_sym {
        None
    } else {
        extract_symbol(node, kind, ctx)
    } {
        let qname = sym.qualified_name.clone();
        let name = sym.name.clone();
        // A C header may provide an extern prototype and an inline body in
        // alternative preprocessor branches. Keep both linkage possibilities.
        if ctx.language == Language::C && kind == "function_definition"
            && !sym.exported && sym.signature.split_whitespace().any(|w| w == "inline")
            && has_alternate_prototype(node, &name, ctx)
        {
            ctx.push_local_binding("<module>".into(), name.clone(), "@conditional_extern".into());
        }
        if ctx.language.is_js()
            && matches!(sym.kind, SymbolKind::Class | SymbolKind::Interface | SymbolKind::Enum | SymbolKind::TypeAlias)
            && (!ctx.scope_stack.is_empty() || !ctx.active_fn_stack.is_empty())
        {
            ctx.bind_js_class(&name);
        }
        if ctx.language == Language::Python && sym.kind == SymbolKind::Function && qname.len() > name.len() {
            ctx.py_inner.insert(name.clone());
        }
        let is_nested_sym = sym.signature.starts_with("@nested ");
        if matches!(kind, "pair" | "method_definition") {
            if let Some(ty) = ctx.parent_of(node).and_then(|object| ts_object_type(object, true, ctx)).filter(|ty| is_type_name(ty)) {
                ctx.field_types.push((qname.clone(), format!("{TS_MEMBER_OF}{name}"), ty));
            }
        }
        if is_nested_sym {
            ctx.local_fn_lines.insert(qname.clone(), sym.start_line);
            if kind == "pair" {
                ctx.js_entries.insert(node.id());
            }
        }
        // Fold consecutive/multiple bodyless TS overload signatures (`abstract resolve(...)` x5
        // or overloaded interface methods) into a single symbol spanning all overload lines.
        let is_ts_method = sym.kind == SymbolKind::Method
            && matches!(ctx.language, Language::TypeScript | Language::Tsx);
        let folded_ts_overload = !is_callable
            && is_ts_method
            && if let Some(&prev_idx) = ctx.ts_method_last_idx.get(&sym.qualified_name) {
                let prev = &mut ctx.symbols[prev_idx];
                prev.end_line = prev.end_line.max(sym.end_line);
                true
            } else {
                false
            };
        if !folded_ts_overload {
            let sym_idx = ctx.symbols.len();
            if is_ts_method {
                ctx.ts_method_last_idx
                    .insert(sym.qualified_name.clone(), sym_idx);
            }
            if ctx.language == Language::Swift
                && matches!(
                    kind,
                    "function_declaration" | "protocol_function_declaration" | "init_declaration"
                )
            {
                if let Some(params) = swift_param_list(node, ctx) {
                    ctx.swift_params.push((sym.start_line, params));
                }
            }
            if ctx.language == Language::Swift && kind == "enum_entry" {
                let data = node.child_by_field_name("data_contents").map(|d| ctx.text(d));
                if let Some(sig) = crate::swift_args::parse_enum_case(data) {
                    ctx.swift_params.push((sym.start_line, sig.to_stored()));
                }
            }
            if ctx.language == Language::Kotlin && kind == "type_alias" {
                let ty = node.named_child(node.named_child_count() as u32 - 1);
                let of = ty.and_then(|ty| match ctx.kind_of(ty) {
                    "user_type" => Some(clean_kotlin_swift_type_name(ctx.text(ty))),
                    _ => kotlin_function_type(ty, None, &kotlin_type_variables(node, ctx), ctx).map(|of| format!("{KOTLIN_FUNCTION_TYPE}{of}")),
                });
                if let Some(of) = of.filter(|of| !of.is_empty() && *of != name) {
                    ctx.field_types.push((name.clone(), "=".to_string(), of));
                }
            }
            // Kotlin `fun Route.param(name: String, build: Route.() -> Unit)`: calls in the
            // trailing lambda of `param(..) { }` have an implicit `Route` receiver.
            if ctx.language == Language::Kotlin && kind == "function_declaration" {
                if let Some(ty) = kotlin_last_param_lambda_receiver(&sym.signature) {
                    ctx.field_types.push(("@klr:".to_string(), name.to_string(), ty.to_string()));
                }
                if let Some((on, types)) = kotlin_lambda_gets(node, &qname, ctx) {
                    ctx.field_types.push((format!("{KOTLIN_LAMBDA}{on}"), name.to_string(), types));
                }
                if let Some(ty) = kotlin_made_type(node, ctx).filter(|_| !is_nested_sym) {
                    let owner = qname.rsplit_once_cc().map_or("", |(owner, _)| owner);
                    ctx.field_types.push((owner.to_string(), format!("{RETURNED}{name}"), ty));
                }
            }
            if ctx.language == Language::Ruby && name == "new" && ruby_is_of_class(node, ctx) {
                let owner = qname.rsplit_once_cc().map_or("", |(owner, _)| owner);
                ctx.field_types.push((owner.to_string(), RUBY_OWN_NEW.to_string(), sym.start_line.to_string()));
            }
            ctx.symbols.push(sym);
            if kind == "local_function_statement" && ctx.language == Language::CSharp {
                ctx.bind_local(&name, format!("@fn:{qname}"));
            }
            if is_nested_sym || ctx.local_fn_lines.contains_key(&qname) {
                // Another function of that name gets another one at the end of the file.
                ctx.local_binding_index.remove(&qname);
            }
            if is_nested_sym {
                nested_span_idx = Some(ctx.nested_spans.len());
                ctx.nested_spans.push(NestedSpan {
                    sym_idx,
                    sym_end: sym_idx + 1,
                    call_start: ctx.calls.len(),
                    call_end: ctx.calls.len(),
                    bind_start: ctx.local_bindings.len(),
                    bind_end: ctx.local_bindings.len(),
                });
            }
        }
        if enters_scope {
            ctx.scope_stack.push(name);
            ctx.scope_is_namespace.push(kind == "namespace_definition");
            pushed_scope = true;
        }
        if matches!(ctx.language, Language::Java | Language::CSharp)
            && matches!(kind, "interface_declaration" | "annotation_type_declaration")
        {
            ctx.in_interface_depth += 1;
            entered_interface = true;
        }
        if ctx.language == Language::Java
            && kind == "enum_constant"
            && node.child_by_field_id(ctx.ids.f_body).is_some()
        {
            ctx.in_anon_class_depth += 1;
            entered_anon_class = true;
            let (s, e) = node
                .child_by_field_id(ctx.ids.f_body)
                .map_or((0, 0), |b| (b.start_byte(), b.end_byte()));
            ctx.java_anon_types.push((String::new(), s, e));
        }
        if matches!(ctx.language, Language::Java | Language::CSharp)
            && ctx.in_anon_class_depth == 0
            && kind == "record_declaration"
        {
            emit_extra_java_csharp_symbols(node, kind, ctx);
        }
        if is_callable {
            ctx.enter_fn(qname, node);
            pushed_fn = true;
            // Bind Go method receiver variable (`func (s *Server) Handle()` -> `s -> Server`)
            if ctx.language == Language::Go && kind == "method_declaration" {
                if let Some((Some(recv_var), recv_ty)) = extract_go_receiver(node, ctx) {
                    ctx.bind_local(&recv_var, recv_ty);
                }
            }
        }
    } else if matches!(ctx.language, Language::Java | Language::CSharp)
        && ctx.in_anon_class_depth == 0
        && matches!(
            kind,
            "field_declaration" | "constant_declaration" | "event_field_declaration"
        )
    {
        let first = ctx.symbols.len();
        emit_extra_java_csharp_symbols(node, kind, ctx);
        // `int size = Count();` in a class: the field calls it.
        if let Some(field) = ctx.symbols.get(first).filter(|_| ctx.language == Language::CSharp) {
            ctx.enter_fn(field.qualified_name.clone(), node);
            pushed_fn = true;
        }
    } else if (ctx.language == Language::Php
        && matches!(kind, "property_declaration" | "const_declaration"))
        || (ctx.language == Language::Ruby && matches!(kind, "call" | "assignment" | "alias"))
    {
        emit_extra_php_ruby_symbols(node, kind, ctx);
        // `Info = Struct.new(:a, :b) do def create = a.new end`: the block is the class body.
        if ctx.language == Language::Ruby && kind == "assignment" {
            if let Some(cname) = ruby_struct_with_body(node, ctx) {
                ctx.scope_stack.push(cname.to_string());
                ctx.scope_is_namespace.push(false);
                pushed_scope = true;
            }
        }
    } else if ctx.language == Language::Swift && kind == "class_declaration" {
        // Swift `extension Foo: Protocol { ... }` pushes `Foo` onto scope_stack without emitting
        // a duplicate class symbol!
        if node
            .child_by_field_id(ctx.ids.f_declaration_kind)
            .is_some_and(|dk| ctx.text(dk).trim() == "extension")
        {
            if let Some(nn) = node.child_by_field_id(ctx.ids.f_name) {
                let raw = ctx.text(nn).trim();
                let mut ext_name = clean_swift_type_name(raw);
                // `extension [String]` / `extension [K: V]`: the sugared library type.
                if ext_name.is_empty() {
                    if let Some(lit) = swift_collection_literal_type(raw) {
                        ext_name = lit.to_string();
                    }
                }
                // `extension String`: the name says nothing of a receiver, but the members have
                // an owner.
                if ext_name.is_empty() {
                    let name = raw.split(['<', ' ']).next().unwrap_or("").rsplit('.').next().unwrap_or("");
                    if is_ident(name) {
                        ext_name = name.to_string();
                    }
                }
                if !ext_name.is_empty() {
                    let extended = Some(swift_type_name(raw)).filter(|name| !name.is_empty()).unwrap_or_else(|| ext_name.clone());
                    let bases = extract_swift_supertypes(node, ctx);
                    ctx.extension_bases.extend(bases.into_iter().map(|base| (extended.clone(), base)));
                    ctx.scope_stack.push(ext_name);
                    ctx.scope_is_namespace.push(false);
                    pushed_scope = true;
                }
            }
        }
    } else if ctx.language == Language::Rust && kind == "impl_item" {
        if let Some(ty) = ctx.field(node, ctx.ids.f_type) {
            let mut ty_name = clean_type_name(ctx.text(ty));
            // `impl Asset for &'a str`, `for [u8]`: the methods have an owner.
            if ty_name.is_empty() {
                ty_name = rust_owner_name(ctx.text(ty));
                // `impl<M: Matcher> Matcher for &M`: `M` is any type.
                let params = node.child_by_field_name("type_parameters").map_or("", |p| ctx.text(p));
                if params.split(|c: char| !c.is_alphanumeric() && c != '_').any(|p| p == ty_name) {
                    ty_name.clear();
                }
            }
            if !ty_name.is_empty() {
                let class = ctx.qualify(&ty_name);
                // `struct Core<S> { sink: S }` and `impl<S: Sink> Core<S>`
                for (parameter, bound) in rust_bounds(&[node], ctx) {
                    if bound.strip_suffix(crate::rust_types::BOUND) != Some(parameter) {
                        ctx.field_types.push((class.clone(), format!("{RUST_PARAMETER}{parameter}"), bound));
                    }
                }
                if let Some(of) = node.child_by_field_name("trait") {
                    emit_rust_impl(of, class, ctx);
                }
                ctx.scope_stack.push(ty_name);
                ctx.scope_is_namespace.push(false);
                pushed_scope = true;
            }
        }
    } else if matches!(
        ctx.language,
        Language::TypeScript | Language::Tsx | Language::JavaScript
    ) && matches!(
        kind,
        "variable_declarator" | "public_field_definition" | "field_definition" | "pair"
    ) && ctx.active_fn_stack.is_empty()
    {
        // Push object-literal namespace (`const api = { ... }`, `versionConstraint = { storage() { ... } }`,
        // `nested: { ... }`) so methods inside object literals carry their full path instead of clashing
        // with owning class methods!
        let name_fid = if kind == "pair" {
            ctx.ids.f_key
        } else {
            ctx.ids.f_name
        };
        if let (Some(name_node), Some(val_node)) = (
            ctx.field(node, name_fid),
            ctx.field(node, ctx.ids.f_value),
        ) {
            if js_object_in(val_node, ctx).is_some() {
                // `[kStore]: { .. }` in a class or an object.
                let obj_name = ctx.text(name_node).trim().trim_start_matches('[').trim_end_matches(']');
                if is_ident(obj_name) {
                    ctx.scope_stack.push(obj_name.to_string());
                    ctx.scope_is_namespace.push(false);
                    pushed_scope = true;
                }
            }
        }
    } else if let Some(class) = js_prototype_object(node, kind, ctx) {
        ctx.scope_stack.push(class);
        ctx.scope_is_namespace.push(false);
        pushed_scope = true;
    } else if ctx.file_is_test
        && matches!(
            ctx.language,
            Language::TypeScript | Language::Tsx | Language::JavaScript
        )
        && kind == "call_expression"
    {
        // Jest/Vitest/Mocha test blocks (`describe('Suite', () => ...)`, `it('works', () => ...)`)
        if let Some((is_suite, label, emit_sym)) = extract_js_test_block(node, ctx) {
            if is_suite {
                ctx.scope_stack.push(label);
                ctx.scope_is_namespace.push(false);
                pushed_scope = true;
            } else {
                let qname = ctx.js_test_name(&label);
                if emit_sym {
                    let start_line = node.start_position().row + 1;
                    let end_line = node.end_position().row + 1;
                    let mut sym = make_sym(
                        &label,
                        SymbolKind::Function,
                        start_line,
                        end_line,
                        false,
                        Vec::new(),
                        node,
                        ctx,
                    );
                    sym.qualified_name.clone_from(&qname);
                    ctx.symbols.push(sym);
                }
                ctx.enter_fn(qname, node);
                pushed_fn = true;
            }
        }
    }
    }

        if pushed_fn
            || pushed_scope
            || entered_test_mod
            || entered_type_checking
            || entered_ambient
            || entered_ts_type
            || entered_ts_decorated_class
            || entered_anon_class
            || entered_interface
            || nested_span_idx.is_some()
        {
            stack.push(WalkEvent::Exit {
                pushed_fn,
                pushed_scope,
                entered_test_mod,
                entered_type_checking,
                entered_ambient,
                entered_ts_type,
                entered_ts_decorated_class,
                entered_anon_class,
                entered_interface,
                nested_span_idx,
            });
        }

        let before = stack.len();
        let sib_end = push_children_cursor(
            node,
            depth,
            record_siblings,
            ctx.ids,
            &mut cursor,
            &mut stack,
            &mut ctx.sibling_arena,
        );
        ctx.ancestors[anc_idx].3 = sib_end;
        push_broken(node, depth, before, &mut stack, ctx);
    }
}

fn has_alternate_prototype(node: Node, name: &str, ctx: &ExtractCtx) -> bool {
    let Some(branch) = node.parent() else { return false };
    let other = match ctx.kind_of(branch) {
        "preproc_else" | "preproc_elif" => branch.parent(),
        "preproc_if" | "preproc_ifdef" => branch.child_by_field_name("alternative"),
        _ => None,
    };
    let Some(other) = other else { return false };
    let mut cursor = other.walk();
    let found = other.named_children(&mut cursor).any(|decl| {
        ctx.kind_of(decl) == "declaration"
            && !ctx.text(decl).trim_start().starts_with("static ")
            && decl.child_by_field_id(ctx.ids.f_declarator)
                .and_then(|d| extract_c_declarator_name(d, ctx))
                .is_some_and(|n| n == name)
    });
    found
}

fn extract_symbol<'a, 't>(
    node: Node<'t>,
    kind: &str,
    ctx: &ExtractCtx<'a, 't>,
) -> Option<(ParsedSymbol, bool, bool)> {
    let start_line = node.start_position().row + 1;
    let end_line = node.end_position().row + 1;

    match ctx.language {
        Language::Rust => {
            // Only true public items (`pub fn`, `pub struct`, etc.) are `exported`;
            // crate/module-restricted items (`pub(crate)`, `pub(super)`, `pub(in ...)`) stay internal
            // so public API symbols always win impact tie-breaks over internal helpers.
            let is_rust_pub = || {
                let trimmed = ctx.text(node).trim_start();
                trimmed.starts_with("pub")
                    && !trimmed.starts_with("pub(")
                    && trimmed
                        .as_bytes()
                        .get(3)
                        .map(|b| b.is_ascii_whitespace())
                        .unwrap_or(false)
            };
            match kind {
                "function_item" => {
                    let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n))?;
                    let sym_kind = if ctx.scope_stack.is_empty() {
                        SymbolKind::Function
                    } else {
                        SymbolKind::Method
                    };
                    Some((
                        make_sym(name, sym_kind, start_line, end_line, is_rust_pub(), Vec::new(), node, ctx),
                        false,
                        true,
                    ))
                }
                // A method that a trait declares without a body, and not one of an `extern` block.
                "function_signature_item" => {
                    let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n))?;
                    let owner = ctx.parent_of(node).and_then(|members| ctx.parent_of(members));
                    owner.filter(|owner| ctx.kind_of(*owner) == "trait_item")?;
                    Some((
                        make_sym(name, SymbolKind::Method, start_line, end_line, is_rust_pub(), Vec::new(), node, ctx),
                        false,
                        false,
                    ))
                }
                "struct_item" => {
                    let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n))?;
                    Some((
                        make_sym(name, SymbolKind::Struct, start_line, end_line, is_rust_pub(), Vec::new(), node, ctx),
                        true,
                        false,
                    ))
                }
                "enum_item" => {
                    let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n))?;
                    Some((
                        make_sym(name, SymbolKind::Enum, start_line, end_line, is_rust_pub(), Vec::new(), node, ctx),
                        true,
                        false,
                    ))
                }
                "trait_item" => {
                    let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n))?;
                    Some((
                        make_sym(name, SymbolKind::Trait, start_line, end_line, is_rust_pub(), Vec::new(), node, ctx),
                        true,
                        false,
                    ))
                }
                "type_item" => {
                    let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n))?;
                    Some((
                        make_sym(name, SymbolKind::TypeAlias, start_line, end_line, is_rust_pub(), Vec::new(), node, ctx),
                        false,
                        false,
                    ))
                }
                "const_item" | "static_item" => {
                    if !ctx.active_fn_stack.is_empty() {
                        return None;
                    }
                    let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n))?;
                    Some((
                        make_sym(name, SymbolKind::Constant, start_line, end_line, is_rust_pub(), Vec::new(), node, ctx),
                        false,
                        false,
                    ))
                }
                "macro_definition" => {
                    let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n))?;
                    let macro_exported = has_rust_macro_export_attr(node, ctx);
                    Some((
                        make_sym(name, SymbolKind::Function, start_line, end_line, macro_exported, Vec::new(), node, ctx),
                        false,
                        false,
                    ))
                }
                _ => None,
            }
        }
        Language::TypeScript | Language::Tsx | Language::JavaScript => {
            let check_parent_is_export = || {
                ctx.parent_of(node)
                    .map(|p| {
                        ctx.kind_of(p) == "export_statement"
                            || (ctx.kind_of(p) == "ambient_declaration"
                                && ctx
                                    .parent_of(p)
                                    .map(|gp| ctx.kind_of(gp) == "export_statement")
                                    .unwrap_or(false))
                    })
                    .unwrap_or(false)
            };
            let finalize_ts = |mut sym: ParsedSymbol| -> ParsedSymbol {
                let is_ambient = ctx.in_ambient_depth > 0
                    || ctx
                        .parent_of(node)
                        .map(|p| ctx.kind_of(p) == "ambient_declaration")
                        .unwrap_or(false);
                if is_ambient && !sym.signature.starts_with("declare ") {
                    sym.signature = format!("declare {}", sym.signature);
                }
                sym
            };
            match kind {
                "function_declaration" | "generator_function_declaration" => {
                    if let Some((name, qname)) = ts_nested_fn_info(node, ctx) {
                        if ctx.local_fn_lines.contains_key(&qname) {
                            return None;
                        }
                        let mut sym = make_sym_nested(
                            name,
                            SymbolKind::Function,
                            start_line,
                            end_line,
                            node,
                            ctx,
                        );
                        sym.qualified_name = qname;
                        sym.signature = format!("@nested {}", sym.signature);
                        return Some((sym, false, true));
                    }
                    let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n))?;
                    let parent_is_export = check_parent_is_export();
                    let anchor = if parent_is_export {
                        ctx.parent_of(node).unwrap_or(node)
                    } else {
                        node
                    };
                    let eff_start = ts_overload_group_start_line(
                        anchor,
                        name,
                        "function_signature",
                        start_line,
                        ctx,
                    );
                    let mut sym =
                        make_sym(name, SymbolKind::Function, eff_start, end_line, parent_is_export, Vec::new(), node, ctx);
                    note_overloads(&mut sym, start_line);
                    Some((finalize_ts(sym), false, true))
                }
                "method_definition" => {
                    let name_node = node.child_by_field_id(ctx.ids.f_name)?;
                    let name = ctx.text(name_node).trim();
                    if name.is_empty() {
                        return None;
                    }
                    if let Some(sym) = js_described_member(node, name, ctx) {
                        return Some((finalize_ts(sym), false, true));
                    }
                    let parent_opt = ctx.parent_of(node);
                    let eff_start = if parent_opt
                        .map(|p| ctx.kind_of(p) == "class_body")
                        .unwrap_or(false)
                    {
                        ts_overload_group_start_line(
                            node,
                            name,
                            "method_signature",
                            start_line,
                            ctx,
                        )
                    } else {
                        start_line
                    };
                    let exported = !ts_member_is_private(node, name, ctx);
                    let mut sym = make_sym(
                        name,
                        SymbolKind::Method,
                        eff_start,
                        end_line,
                        exported,
                        Vec::new(),
                        node,
                        ctx,
                    );
                    note_overloads(&mut sym, start_line);
                    // A shorthand method inside a nested object literal within a function/method body
                    // (e.g. `FastifyAdapter::versionConstraint::storage` returning `{ get() {} }`)
                    // must carry its enclosing callable/object path instead of clashing with `FastifyAdapter::get`!
                    if parent_opt.map(|p| ctx.kind_of(p) == "object").unwrap_or(false)
                        && !ctx.active_fn_stack.is_empty()
                    {
                        if let Some(object) = parent_opt {
                            sym.qualified_name = js_member_qname(object, name, ctx);
                        }
                    }
                    if let Some(acc_prefix) = ts_method_accessor_prefix(node, name_node, ctx) {
                        sym.signature = format!("{}{}", acc_prefix, sym.signature);
                    } else if parent_opt.is_some_and(|object| is_called_by_js_engine(name, object, ctx)) {
                        // `app.get()` is another one.
                        sym.signature.insert_str(0, "@nested ");
                    }
                    Some((finalize_ts(sym), false, true))
                }
                "abstract_method_signature" | "method_signature" => {
                    let name_node = node.child_by_field_id(ctx.ids.f_name)?;
                    let name = ctx.text(name_node).trim();
                    if name.is_empty() {
                        return None;
                    }
                    if kind == "method_signature" {
                        let Some(parent) = ctx.parent_of(node) else {
                            return None;
                        };
                        if ctx.scope_stack.is_empty() {
                            return None;
                        }
                        match ctx.kind_of(parent) {
                            "interface_body" => {}
                            "object_type" if ts_type_declared_by(parent, ctx).is_some() => {}
                            "class_body" => {
                                let has_impl_body = {
                                    let mut map = ctx.ts_class_body_methods.borrow_mut();
                                    let methods = map.entry(parent.id()).or_insert_with(|| {
                                        let mut set = FastSet::default();
                                        let mut c = parent.walk();
                                        let k_md = ctx.ids.k_method_definition;
                                        for sib in parent.children(&mut c) {
                                            if sib.kind_id() == k_md {
                                                if let Some(n) = ctx.field(sib, ctx.ids.f_name) {
                                                    set.insert(ctx.text(n).trim().to_string());
                                                }
                                            }
                                        }
                                        set
                                    });
                                    methods.contains(name)
                                };
                                if has_impl_body {
                                    return None;
                                }
                            }
                            _ => return None,
                        }
                    }
                    let exported = !ts_member_is_private(node, name, ctx);
                    let mut sym = make_sym(
                        name,
                        SymbolKind::Method,
                        start_line,
                        end_line,
                        exported,
                        Vec::new(),
                        node,
                        ctx,
                    );
                    if let Some(acc_prefix) = ts_method_accessor_prefix(node, name_node, ctx) {
                        sym.signature = format!("{}{}", acc_prefix, sym.signature);
                    }
                    if ctx.parent_of(node).is_some_and(|parent| ctx.kind_of(parent) == "object_type") {
                        sym.mark_header_only();
                    }
                    Some((finalize_ts(sym), false, false))
                }
                // `clear: (kind: string) => void` in an interface or in the object type of a `type`
                "property_signature" => {
                    let name = ctx.text(node.child_by_field_id(ctx.ids.f_name)?).trim();
                    let is_function = node.child_by_field_id(ctx.ids.f_type).is_some_and(|ty| ts_is_function_type(ty, ctx));
                    let members = ctx.parent_of(node).filter(|_| is_function && is_ident(name))?;
                    if ctx.kind_of(members) != "interface_body" && ts_type_declared_by(members, ctx).is_none() {
                        return None;
                    }
                    let mut sym = make_sym(name, SymbolKind::Method, start_line, end_line, true, Vec::new(), node, ctx);
                    sym.mark_header_only();
                    Some((finalize_ts(sym), false, false))
                }
                "public_field_definition" | "field_definition" => {
                    let name_node = node
                        .child_by_field_id(ctx.ids.f_name)
                        .or_else(|| node.child_by_field_id(ctx.ids.f_property))?;
                    let name = ctx.text(name_node).trim();
                    if !is_ident(name.trim_start_matches('#')) {
                        return None;
                    }
                    let exported = !ts_member_is_private(node, name, ctx);
                    // Index arrow/function class properties (`handle = (n) => ...`, `static buildHelpMessage = (...) => ...`)
                    if let Some(val) = node.child_by_field_id(ctx.ids.f_value) {
                        if matches!(ctx.kind_of(val), "arrow_function" | "function_expression") {
                            return Some((
                                finalize_ts(make_sym(
                                    name,
                                    SymbolKind::Method,
                                    start_line,
                                    end_line,
                                    exported,
                                    Vec::new(),
                                    node,
                                    ctx,
                                )),
                                false,
                                true,
                            ));
                        }
                    }
                    // Q5.3 (JS only): emit non-callable class fields as `SymbolKind::Field` for outline.
                    if ctx.language == Language::JavaScript {
                        return Some((
                            make_sym(
                                name,
                                SymbolKind::Field,
                                start_line,
                                end_line,
                                exported,
                                Vec::new(),
                                node,
                                ctx,
                            ),
                            false,
                            false,
                        ));
                    }
                    None
                }
                "class_declaration" | "abstract_class_declaration" => {
                    let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n))?;
                    let supertypes = extract_js_supertypes(node, ctx);
                    Some((
                        finalize_ts(make_sym(
                            name,
                            SymbolKind::Class,
                            start_line,
                            end_line,
                            check_parent_is_export(),
                            supertypes,
                            node,
                            ctx,
                        )),
                        true,
                        false,
                    ))
                }
                "interface_declaration" => {
                    let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n))?;
                    let supertypes = extract_js_supertypes(node, ctx);
                    Some((
                        finalize_ts(make_sym(
                            name,
                            SymbolKind::Interface,
                            start_line,
                            end_line,
                            check_parent_is_export(),
                            supertypes,
                            node,
                            ctx,
                        )),
                        true,
                        false,
                    ))
                }
                "type_alias_declaration" => {
                    let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n))?;
                    Some((
                        finalize_ts(make_sym(
                            name,
                            SymbolKind::TypeAlias,
                            start_line,
                            end_line,
                            check_parent_is_export(),
                            Vec::new(),
                            node,
                            ctx,
                        )),
                        node.child_by_field_id(ctx.ids.f_value).is_some_and(|ty| ts_has_members(ty, ctx)),
                        false,
                    ))
                }
                "enum_declaration" => {
                    let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n))?;
                    Some((
                        finalize_ts(make_sym(
                            name,
                            SymbolKind::Enum,
                            start_line,
                            end_line,
                            check_parent_is_export(),
                            Vec::new(),
                            node,
                            ctx,
                        )),
                        true,
                        false,
                    ))
                }
                "variable_declarator" => {
                    // Capture nested functions inside TS/TSX/JS functions/components (`@nested `)
                    if !ctx.active_fn_stack.is_empty() {
                        let (name, qname) = ts_nested_fn_info(node, ctx)?;
                        if ctx.local_fn_lines.contains_key(&qname) {
                            return None;
                        }
                        let mut sym = make_sym_nested(
                            name,
                            SymbolKind::Function,
                            start_line,
                            end_line,
                            node,
                            ctx,
                        );
                        sym.qualified_name = qname;
                        sym.signature = format!("@nested {}", sym.signature);
                        return Some((sym, false, true));
                    }
                    // Capture top-level arrow functions (`export const foo = (...) => ...`),
                    // `memo`/`forwardRef`/`observer`-wrapped components (R4b),
                    // and exported constants (`export const STATIC_CONTEXT = ...`)
                    let val = node.child_by_field_id(ctx.ids.f_value)?;
                    let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n))?;
                    if !is_ident(name) {
                        return None;
                    }
                    let exported = ctx
                        .parent_of(node)
                        .and_then(|p| ctx.parent_of(p))
                        .map(|gp| {
                            ctx.kind_of(gp) == "export_statement"
                                || (ctx.kind_of(gp) == "ambient_declaration"
                                    && ctx
                                        .parent_of(gp)
                                        .map(|ggp| ctx.kind_of(ggp) == "export_statement")
                                        .unwrap_or(false))
                        })
                        .unwrap_or(false);
                    if matches!(ctx.kind_of(val), "arrow_function" | "function_expression") {
                        return Some((
                            finalize_ts(make_sym(
                                name,
                                SymbolKind::Function,
                                start_line,
                                end_line,
                                exported,
                                Vec::new(),
                                node,
                                ctx,
                            )),
                            false,
                            true,
                        ));
                    }
                    if ts_is_component_wrapper_call(val, ctx, 0) {
                        return Some((
                            finalize_ts(make_sym(
                                name,
                                SymbolKind::Constant,
                                start_line,
                                end_line,
                                exported,
                                Vec::new(),
                                node,
                                ctx,
                            )),
                            false,
                            true,
                        ));
                    }
                    if exported {
                        let enters_obj = js_object_in(val, ctx).is_some();
                        return Some((
                            finalize_ts(make_sym(
                                name,
                                SymbolKind::Constant,
                                start_line,
                                end_line,
                                true,
                                Vec::new(),
                                node,
                                ctx,
                            )),
                            enters_obj,
                            false,
                        ));
                    }
                    // Q5.3 (JS only): emit top-level non-require variables as non-callable `SymbolKind::Variable`
                    // so JS outline includes top-level `const`/`let`/`var` without polluting call/type/barrel resolution.
                    // Top level means the declaration sits in the program itself (or an `export`):
                    // an empty scope stack also holds inside anonymous callbacks
                    // (`x.forEach(function () { var byte = 0; })`), whose locals are not module members.
                    let at_program_level = node
                        .parent()
                        .and_then(|decl| decl.parent())
                        .is_some_and(|p| matches!(ctx.kind_of(p), "program" | "export_statement"));
                    if ctx.language == Language::JavaScript
                        && ctx.scope_stack.is_empty()
                        && at_program_level
                        && !is_js_require_expr(val, ctx)
                    {
                        return Some((
                            make_sym(
                                name,
                                SymbolKind::Variable,
                                start_line,
                                end_line,
                                false,
                                Vec::new(),
                                node,
                                ctx,
                            ),
                            js_object_in(val, ctx).is_some(),
                            false,
                        ));
                    }
                    None
                }
                "pair" => {
                    // Capture object-literal methods/arrows (`api = { submitItem: (idx) => invoke(...) }`)
                    let val = node.child_by_field_id(ctx.ids.f_value)?;
                    let is_function = matches!(ctx.kind_of(val), "arrow_function" | "function_expression");
                    if let Some(sym) = node.child_by_field_id(ctx.ids.f_key).filter(|_| is_function).and_then(|key| js_described_member(node, ctx.text(key), ctx)) {
                        return Some((finalize_ts(sym), false, true));
                    }
                    if is_function && (ctx.scope_stack.is_empty() || !ctx.active_fn_stack.is_empty()) {
                        let object = ctx.parent_of(node)?;
                        let key = node.child_by_field_id(ctx.ids.f_key).map(|n| ctx.text(n).trim()).filter(|key| is_ident(key))?;
                        // That of an object which goes to something else, `app.route({ handler: () => {} })`, is called there.
                        let is_given = !ctx.active_fn_stack.is_empty() && is_js_object_of_function(object, ctx);
                        if !is_given && is_called_by_js_engine(key, object, ctx) {
                            return None;
                        }
                        let mut sym = make_sym(key, SymbolKind::Method, start_line, end_line, is_given, Vec::new(), node, ctx);
                        let qname = js_member_qname(object, key, ctx);
                        sym.qualified_name = if is_given { qname } else { js_local_qname(qname, start_line, ctx) };
                        sym.signature.insert_str(0, if is_given { "@escaping " } else { "@nested " });
                        return Some((finalize_ts(sym), false, true));
                    }
                    if ctx.scope_stack.is_empty() {
                        return None;
                    }
                    if is_function {
                        let key = node.child_by_field_id(ctx.ids.f_key).map(|n| ctx.text(n))?.trim();
                        if is_ident(key) {
                            return Some((
                                make_sym(
                                    key,
                                    SymbolKind::Method,
                                    start_line,
                                    end_line,
                                    true,
                                    Vec::new(),
                                    node,
                                    ctx,
                                ),
                                false,
                                true,
                            ));
                        }
                    }
                    None
                }
                "assignment_expression" => {
                    // Capture module-level inline compound-component / static member assignments
                    // (`Menu.Item = ({ text }) => <li>{text}</li>;`) AND JS CommonJS exports
                    // (`module.exports = function noopSet() {}`, `exports.foo = () => {}`, `module.exports.foo = ...`).
                    if !ctx.active_fn_stack.is_empty() {
                        return None;
                    }
                    let left = node.child_by_field_id(ctx.ids.f_left)?;
                    let right = node.child_by_field_id(ctx.ids.f_right)?;
                    if ctx.kind_of(left) != "member_expression"
                        || !matches!(ctx.kind_of(right), "arrow_function" | "function_expression" | "generator_function")
                    {
                        return None;
                    }
                    // `Reply.prototype.send = function (payload) {}` is a method of `Reply`.
                    let member = left.child_by_field_id(ctx.ids.f_property).map(|n| ctx.text(n).trim()).filter(|name| is_ident(name));
                    if let (Some(class), Some(name)) = (left.child_by_field_id(ctx.ids.f_object).and_then(|of| js_prototype_of(of, ctx)), member) {
                        let mut sym = make_sym(name, SymbolKind::Method, start_line, end_line, true, Vec::new(), node, ctx);
                        sym.qualified_name = ctx.qualify(&format!("{class}::{name}"));
                        return Some((finalize_ts(sym), false, true));
                    }
                    if !ctx.scope_stack.is_empty() || ctx.kind_of(right) == "generator_function" {
                        return None;
                    }
                    let lhs_txt = ctx.text(left).trim();
                    if ctx.language == Language::JavaScript {
                        // Q5.4: `module.exports = function noopSet() {}` -> keep `noopSet` (never `module::exports`!)
                        if lhs_txt == "module.exports" {
                            // An anonymous one (`module.exports = function (fastify, opts) {}`)
                            // is the module's `exports`.
                            let fn_name = right
                                .child_by_field_id(ctx.ids.f_name)
                                .map(|n| ctx.text(n).trim())
                                .filter(|s| is_ident(s))
                                .unwrap_or("exports");
                            return Some((
                                make_sym(
                                    fn_name,
                                    SymbolKind::Function,
                                    start_line,
                                    end_line,
                                    true,
                                    Vec::new(),
                                    node,
                                    ctx,
                                ),
                                false,
                                true,
                            ));
                        }
                        // `exports.foo = ...` or `module.exports.foo = ...` -> exported top-level Function `foo`
                        if let Some(exp_prop) = lhs_txt
                            .strip_prefix("module.exports.")
                            .or_else(|| lhs_txt.strip_prefix("exports."))
                        {
                            if is_ident(exp_prop) {
                                return Some((
                                    make_sym(
                                        exp_prop,
                                        SymbolKind::Function,
                                        start_line,
                                        end_line,
                                        true,
                                        Vec::new(),
                                        node,
                                        ctx,
                                    ),
                                    false,
                                    true,
                                ));
                            }
                            return None;
                        }
                    }
                    let obj = left.child_by_field_id(ctx.ids.f_object).map(|n| ctx.text(n).trim())?;
                    let prop = left.child_by_field_id(ctx.ids.f_property).map(|n| ctx.text(n).trim())?;
                    if !is_ident(obj) || !is_ident(prop) {
                        return None;
                    }
                    let mut sym = make_sym(
                        prop,
                        SymbolKind::Method,
                        start_line,
                        end_line,
                        true,
                        Vec::new(),
                        node,
                        ctx,
                    );
                    sym.qualified_name = format!("{}::{}", obj, prop);
                    Some((finalize_ts(sym), false, true))
                }
                _ => None,
            }
        }
        Language::Python => match kind {
            "function_definition" => {
                let is_type_checking_stub = ctx.in_type_checking_depth > 0;
                let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n))?;
                // Distinguish a true nested function inside another function/method
                // (`class A: def m: def inner:`) from a method of a class nested inside a function
                // (`def test_x(): class Model(BaseModel): def foo(self):`).
                let mut enclosing_def_kind = "";
                let mut cur_p = ctx.parent_of(node);
                while let Some(p) = cur_p {
                    let pk = ctx.kind_of(p);
                    if pk == "class_definition" || pk == "function_definition" {
                        enclosing_def_kind = pk;
                        break;
                    }
                    cur_p = ctx.parent_of(p);
                }
                let is_nested_fn = enclosing_def_kind == "function_definition";
                let sym_kind = if enclosing_def_kind == "class_definition" {
                    SymbolKind::Method
                } else {
                    SymbolKind::Function
                };
                let exported = !is_type_checking_stub
                    && !is_nested_fn
                    && ctx.active_fn_stack.is_empty()
                    && !name.starts_with('_');
                // Include leading `@decorator` lines (`decorated_definition` wrapper) in symbol span,
                // and mark `@property` / `@cached_property` getters in signature so attribute reads
                // (`client.is_closed`, `response.text`) resolve as property references!
                let dec_parent = ctx
                    .parent_of(node)
                    .filter(|p| ctx.kind_of(p) == "decorated_definition");
                // Skip `@overload` / `@typing.overload` type-stub declarations in `.py` files so
                // they never duplicate the real implementation symbol and make calls ambiguous.
                let is_py_overload = dec_parent
                    .map(|p| {
                        let ptxt = ctx.text(p);
                        let head = ptxt.split("def ").next().unwrap_or("");
                        head.lines().any(|l| {
                            let lt = l.trim();
                            lt == "@overload" || (lt.starts_with('@') && lt.ends_with(".overload"))
                        })
                    })
                    .unwrap_or(false);
                if is_py_overload {
                    return None;
                }
                let eff_start = dec_parent
                    .map(|p| p.start_position().row + 1)
                    .unwrap_or(start_line);
                let is_py_property = dec_parent
                    .map(|p| {
                        let ptxt = ctx.text(p);
                        let head = ptxt.split("def ").next().unwrap_or("");
                        head.lines().any(|l| {
                            let lt = l.trim();
                            lt == "@property"
                                || lt == "@cached_property"
                                || lt.ends_with(".cached_property")
                        })
                    })
                    .unwrap_or(false);
                let is_py_setter = !is_py_property
                    && dec_parent
                        .map(|p| {
                            let ptxt = ctx.text(p);
                            let head = ptxt.split("def ").next().unwrap_or("");
                            head.lines().any(|l| {
                                let lt = l.trim();
                                lt.starts_with('@')
                                    && (lt.ends_with(".setter") || lt.ends_with(".deleter"))
                            })
                        })
                        .unwrap_or(false);
                let is_py_registered = dec_parent
                    .map(|p| {
                        let ptxt = ctx.text(p);
                        let head = ptxt.split("def ").next().unwrap_or("");
                        head.lines().any(|l| {
                            let lt = l.trim();
                            let Some(after_at) = lt.strip_prefix('@') else {
                                return false;
                            };
                            let deco_path = after_at
                                .split(['(', ' ', '\t', '#'])
                                .next()
                                .unwrap_or("")
                                .trim();
                            if deco_path.is_empty() {
                                return false;
                            }
                            let has_dot = deco_path.contains('.');
                            let leaf = deco_path.rsplit('.').next().unwrap_or(deco_path);
                            matches!(
                                leaf,
                                "field_validator"
                                    | "model_validator"
                                    | "validator"
                                    | "root_validator"
                                    | "computed_field"
                                    | "field_serializer"
                                    | "model_serializer"
                                    | "errorhandler"
                                    | "exception_handler"
                                    | "after_request"
                                    | "after_this_request"
                                    | "after_app_request"
                                    | "before_request"
                                    | "before_app_request"
                                    | "before_first_request"
                                    | "teardown_request"
                                    | "teardown_app_request"
                                    | "teardown_appcontext"
                                    | "context_processor"
                                    | "app_errorhandler"
                                    | "app_context_processor"
                                    | "url_value_preprocessor"
                                    | "url_defaults"
                                    | "route"
                                    | "api_route"
                                    | "websocket"
                                    | "websocket_route"
                                    | "middleware"
                                    | "on_event"
                                    | "lifespan"
                                    | "reconstructor"
                                    | "validates"
                                    | "listens_for"
                                    | "fixture"
                                    | "shared_task"
                                    | "receiver"
                                    | "hookimpl"
                                    | "command"
                                    | "callback"
                                    | "override"
                            ) || leaf.starts_with("register_")
                                || (has_dot
                                && matches!(
                                    leaf,
                                    "get"
                                        | "post"
                                        | "put"
                                        | "delete"
                                        | "patch"
                                        | "options"
                                        | "head"
                                        | "trace"
                                        | "task"
                                        | "connect"
                                        | "resource"
                                        | "group"
                                        | "subcommand"
                                        | "listener"
                                        | "on"
                                        | "subscribe"
                                        | "register"
                                ))
                        })
                    })
                    .unwrap_or(false);
                let mut sym = make_sym(name, sym_kind, eff_start, end_line, exported, Vec::new(), node, ctx);
                if is_type_checking_stub {
                    sym.signature = format!("@type_checking {}", sym.signature);
                } else if is_py_property && !sym.signature.starts_with("@property ") {
                    if is_py_registered {
                        sym.signature = format!("@property @registered {}", sym.signature);
                    } else {
                        sym.signature = format!("@property {}", sym.signature);
                    }
                } else if is_py_setter && !sym.signature.starts_with("@setter ") {
                    if is_py_registered {
                        sym.signature = format!("@setter @registered {}", sym.signature);
                    } else {
                        sym.signature = format!("@setter {}", sym.signature);
                    }
                } else if is_py_registered {
                    sym.signature = format!("@registered {}", sym.signature);
                }
                // Qualify nested Python closures (`convert_exception_to_response::inner`) AND
                // methods of classes nested inside functions (`test_x::Model::foo`).
                if is_nested_fn {
                    if let Some(enclosing_fn) = ctx.active_fn_stack.last() {
                        sym.qualified_name = format!("{}::{}", enclosing_fn, name);
                    }
                } else if enclosing_def_kind == "class_definition" && !ctx.active_fn_stack.is_empty() {
                    sym.qualified_name = ctx.py_local_name(name, node);
                }
                Some((sym, false, true))
            }
            "class_definition" => {
                let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n))?;
                let mut supertypes = Vec::new();
                if let Some(sup) = node.child_by_field_id(ctx.ids.f_superclasses) {
                    for part in ctx.text(sup).trim_matches(|c| c == '(' || c == ')').split(',') {
                        let trimmed = part.split('=').next().unwrap_or("").trim();
                        if part.contains('=') {
                            continue; // skip keyword args like `metaclass=ModelMetaclass`
                        }
                        let base_no_gen = trimmed.split('[').next().unwrap_or(trimmed).trim();
                        // Preserve qualified `pkg.BaseModel` so resolver can follow module barrels!
                        let dotted_ok = base_no_gen.contains('.')
                            && base_no_gen.split('.').all(is_ident);
                        if dotted_ok {
                            supertypes.push(base_no_gen.to_string());
                        } else {
                            let c = clean_type_name(part);
                            if !c.is_empty() {
                                supertypes.push(c);
                            }
                        }
                    }
                }
                let is_nested_cls = !ctx.active_fn_stack.is_empty();
                let eff_start = ctx
                    .parent_of(node)
                    .filter(|p| ctx.kind_of(p) == "decorated_definition")
                    .map(|p| p.start_position().row + 1)
                    .unwrap_or(start_line);
                let mut sym = make_sym(
                    name,
                    SymbolKind::Class,
                    eff_start,
                    end_line,
                    !is_nested_cls && !name.starts_with('_'),
                    supertypes,
                    node,
                    ctx,
                );
                // Qualify classes defined inside functions (e.g. `def test_x(): class Model(BaseModel):`)
                // so multiple test functions defining `class Model(BaseModel)` don't collide!
                if is_nested_cls {
                    sym.qualified_name = ctx.py_local_name(name, node);
                }
                Some((sym, true, false))
            }
            "assignment" => {
                // Capture module-level Python constants (`DEFAULT_DB_ALIAS = "default"`) and
                // module singletons (`apps = Apps(...)`, `router = ConnectionRouter()`)
                if !ctx.scope_stack.is_empty() || !ctx.active_fn_stack.is_empty() {
                    return None;
                }
                let lhs = node.child_by_field_id(ctx.ids.f_left)?;
                if ctx.kind_of(lhs) != "identifier" {
                    return None;
                }
                let name = ctx.text(lhs).trim();
                if !is_ident(name) {
                    return None;
                }
                let is_all_caps = name.len() >= 2
                    && name
                        .chars()
                        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
                    && name.chars().any(|c| c.is_ascii_uppercase());
                let is_singleton_ctor = node
                    .child_by_field_id(ctx.ids.f_right)
                    .and_then(|rhs| extract_py_ctor_type(rhs, ctx))
                    .is_some();
                if is_all_caps || is_singleton_ctor {
                    return Some((
                        make_sym(
                            name,
                            SymbolKind::Constant,
                            start_line,
                            end_line,
                            !name.starts_with('_'),
                            Vec::new(),
                            node,
                            ctx,
                        ),
                        false,
                        false,
                    ));
                }
                None
            }
            _ => None,
        },
        Language::Go => match kind {
            "function_declaration" => {
                let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n))?;
                let exported = name.chars().next().map(|c| c.is_uppercase()).unwrap_or(false);
                Some((
                    make_sym(name, SymbolKind::Function, start_line, end_line, exported, Vec::new(), node, ctx),
                    false,
                    true,
                ))
            }
            "method_declaration" => {
                let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n))?;
                let exported = name.chars().next().map(|c| c.is_uppercase()).unwrap_or(false);
                let mut sym = make_sym(name, SymbolKind::Method, start_line, end_line, exported, Vec::new(), node, ctx);
                if let Some((_, recv_ty)) = extract_go_receiver(node, ctx) {
                    sym.qualified_name = format!("{}::{}", recv_ty, name);
                }
                Some((sym, false, true))
            }
            // A method that an interface declares, and not one in `w.(interface{ Flush() })`.
            "method_elem" => {
                let interface = ctx.parent_of(node)?;
                let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n))?;
                let exported = name.chars().next().map(|c| c.is_uppercase()).unwrap_or(false);
                ctx.parent_of(interface).filter(|owner| ctx.kind_of(*owner) == "type_spec")?;
                let sym = make_sym(name, SymbolKind::Method, start_line, end_line, exported, Vec::new(), node, ctx);
                Some((sym, false, false))
            }
            "type_spec" | "type_alias" => {
                let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n))?;
                let exported = name.chars().next().map(|c| c.is_uppercase()).unwrap_or(false);
                let ty_node = node.child_by_field_id(ctx.ids.f_type);
                let ty_kind = ty_node
                    .filter(|_| kind == "type_spec")
                    .map(|t| match ctx.kind_of(t) {
                        "struct_type" => SymbolKind::Struct,
                        "interface_type" => SymbolKind::Interface,
                        _ => SymbolKind::TypeAlias,
                    })
                    .unwrap_or(SymbolKind::TypeAlias);
                let enters_scope = matches!(ty_kind, SymbolKind::Struct | SymbolKind::Interface);
                let inside = ty_node.filter(|_| enters_scope).map_or(Vec::new(), |ty| go_types_inside(ty, ctx));
                let supertypes = inside.iter().map(|ty| bare(ty).replace('/', ".")).collect();
                Some((
                    make_sym(name, ty_kind, start_line, end_line, exported, supertypes, node, ctx),
                    enters_scope,
                    false,
                ))
            }
            "const_spec" | "var_spec" if ctx.active_fn_stack.is_empty() && ctx.scope_stack.is_empty() => {
                let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n).trim())?;
                if !is_ident(name) || name == "_" {
                    return None;
                }
                let exported = name.chars().next().map(|c| c.is_uppercase()).unwrap_or(false);
                Some((
                    make_sym(name, SymbolKind::Constant, start_line, end_line, exported, Vec::new(), node, ctx),
                    false,
                    false,
                ))
            }
            _ => None,
        },
        Language::CSharp | Language::Java => {
            if ctx.in_anon_class_depth > 0 {
                if ctx.language == Language::Java && kind == "method_declaration" {
                    let name = ctx.text(node.child_by_field_id(ctx.ids.f_name)?).trim();
                    let mut sym = make_sym(name, SymbolKind::Method, start_line, end_line,
                        false, Vec::new(), node, ctx);
                    let owner = ctx.active_fn_stack.last().or_else(|| ctx.scope_stack.last())?;
                    let body = node.parent()?.start_position();
                    sym.qualified_name = format!("{owner}::<anonymous@{},{}>::{name}",
                        body.row + 1, body.column + 1);
                    sym.signature.insert_str(0, "@nested ");
                    return Some((sym, false, false));
                }
                return None;
            }
            let exported = extract_java_csharp_exported(node, ctx);
            match kind {
                "class_declaration" | "record_declaration" => {
                    let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n).trim())?;
                    let supers = if ctx.language == Language::Java {
                        extract_java_supertypes(node, ctx)
                    } else {
                        extract_csharp_supertypes(node, ctx)
                    };
                    Some((
                        make_sym(name, SymbolKind::Class, start_line, end_line, exported, supers, node, ctx),
                        true,
                        false,
                    ))
                }
                "struct_declaration" => {
                    let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n).trim())?;
                    let supers = extract_csharp_supertypes(node, ctx);
                    Some((
                        make_sym(name, SymbolKind::Struct, start_line, end_line, exported, supers, node, ctx),
                        true,
                        false,
                    ))
                }
                "interface_declaration" | "annotation_type_declaration" => {
                    let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n).trim())?;
                    let supers = if ctx.language == Language::Java {
                        extract_java_supertypes(node, ctx)
                    } else {
                        extract_csharp_supertypes(node, ctx)
                    };
                    Some((
                        make_sym(name, SymbolKind::Interface, start_line, end_line, exported, supers, node, ctx),
                        true,
                        false,
                    ))
                }
                "enum_declaration" => {
                    let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n).trim())?;
                    let supers = if ctx.language == Language::Java {
                        extract_java_supertypes(node, ctx)
                    } else {
                        Vec::new()
                    };
                    Some((
                        make_sym(name, SymbolKind::Enum, start_line, end_line, exported, supers, node, ctx),
                        true,
                        false,
                    ))
                }
                "method_declaration"
                | "constructor_declaration"
                | "compact_constructor_declaration"
                | "annotation_type_element_declaration" => {
                    let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n).trim())?;
                    Some((
                        make_sym(name, SymbolKind::Method, start_line, end_line, exported, Vec::new(), node, ctx),
                        false,
                        true,
                    ))
                }
                "property_declaration" => {
                    let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n).trim())?;
                    Some((
                        make_sym(name, SymbolKind::Property, start_line, end_line, exported, Vec::new(), node, ctx),
                        false,
                        // The code in it, or after its `=`, is the property's.
                        ctx.language == Language::CSharp,
                    ))
                }
                "event_declaration" | "enum_constant" | "enum_member_declaration" => {
                    let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n).trim())?;
                    Some((
                        make_sym(name, SymbolKind::Field, start_line, end_line, exported, Vec::new(), node, ctx),
                        false,
                        false,
                    ))
                }
                "delegate_declaration" => {
                    let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n).trim())?;
                    Some((
                        make_sym(name, SymbolKind::TypeAlias, start_line, end_line, exported, Vec::new(), node, ctx),
                        false,
                        false,
                    ))
                }
                "indexer_declaration" => Some((
                    make_sym("this[]", SymbolKind::Property, start_line, end_line, exported, Vec::new(), node, ctx),
                    false,
                    true,
                )),
                "operator_declaration" => {
                    let op = node
                        .child_by_field_id(ctx.ids.f_operator)
                        .map(|n| ctx.text(n).trim())
                        .unwrap_or("");
                    if op.is_empty() {
                        return None;
                    }
                    let name = format!("operator{}", op);
                    Some((
                        make_sym(&name, SymbolKind::Method, start_line, end_line, exported, Vec::new(), node, ctx),
                        false,
                        true,
                    ))
                }
                "conversion_operator_declaration" => {
                    let ty = node
                        .child_by_field_id(ctx.ids.f_type)
                        .map(|n| ctx.text(n).trim())
                        .unwrap_or("");
                    if ty.is_empty() {
                        return None;
                    }
                    let name = format!("operator {}", ty);
                    Some((
                        make_sym(&name, SymbolKind::Method, start_line, end_line, exported, Vec::new(), node, ctx),
                        false,
                        true,
                    ))
                }
                // A C# local function (`static bool HandleInner(...)` in a method body): a nested
                // symbol that bare calls in its method reach through an `@fn:` binding. Calls in
                // its body stay the method's callees.
                "local_function_statement" if ctx.language == Language::CSharp => {
                    let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n).trim())?;
                    if !is_ident(name) {
                        return None;
                    }
                    let owner = ctx.active_fn_stack.last()?;
                    let mut sym = make_sym_nested(name, SymbolKind::Function, start_line, end_line, node, ctx);
                    sym.qualified_name = format!("{owner}::{name}");
                    sym.signature.insert_str(0, "@nested ");
                    Some((sym, false, false))
                }
                _ => None,
            }
        }
        Language::C | Language::Cpp => match kind {
            // `virtual int size() const = 0;`: no other place defines it.
            "field_declaration" => {
                let name = cpp_pure_virtual_name(node, ctx)?;
                Some((make_sym(&name, SymbolKind::Method, start_line, end_line, true, Vec::new(), node, ctx), false, true))
            }
            "function_definition" if is_c_call_before_block(node, ctx) => None,
            "function_definition" => {
                let decl = node.child_by_field_id(ctx.ids.f_declarator)?;
                let raw_name = extract_c_declarator_name(decl, ctx)?;
                let trimmed = ctx.text(node).trim_start();
                let exported = !trimmed.starts_with("static ");
                if let Some((owner_raw, meth_raw)) = raw_name.rsplit_once_cc() {
                    let owner_clean = strip_cpp_template_args(owner_raw.trim());
                    let meth_clean = strip_cpp_template_args(meth_raw.trim());
                    if meth_clean.is_empty() || is_cpp_keyword(&meth_clean) {
                        return None;
                    }
                    let mut sym = make_sym(
                        &meth_clean,
                        SymbolKind::Method,
                        start_line,
                        end_line,
                        exported,
                        Vec::new(),
                        node,
                        ctx,
                    );
                    let ns_prefix: Vec<&str> = ctx
                        .scope_stack
                        .iter()
                        .zip(ctx.scope_is_namespace.iter())
                        .filter_map(|(s, &is_ns)| is_ns.then_some(s.as_str()))
                        .collect();
                    sym.qualified_name = if owner_clean.is_empty() {
                        if ns_prefix.is_empty() {
                            meth_clean.into_owned()
                        } else {
                            format!("{}::{}", ns_prefix.join("::"), meth_clean)
                        }
                    } else if ns_prefix.is_empty() {
                        format!("{}::{}", owner_clean, meth_clean)
                    } else {
                        format!("{}::{}::{}", ns_prefix.join("::"), owner_clean, meth_clean)
                    };
                    return Some((sym, false, true));
                }
                let sym_name = strip_cpp_template_args(raw_name.trim());
                if sym_name.is_empty() || is_cpp_keyword(&sym_name) {
                    return None;
                }
                let inside_type = ctx.scope_is_namespace.iter().any(|&is_ns| !is_ns);
                // `friend int compare(const A& a, const A& b) {..}` is a function of the namespace.
                let friend = inside_type && ctx.parent_of(node).is_some_and(|p| ctx.kind_of(p) == "friend_declaration");
                let sym_kind = if inside_type && !friend {
                    SymbolKind::Method
                } else {
                    SymbolKind::Function
                };
                let mut sym = make_sym(&sym_name, sym_kind, start_line, end_line, exported, Vec::new(), node, ctx);
                if friend {
                    let spaces = ctx.scope_stack.iter().zip(&ctx.scope_is_namespace).filter(|(_, is_ns)| **is_ns);
                    sym.qualified_name = spaces.map(|(name, _)| format!("{name}::")).collect::<String>() + &sym_name;
                }
                Some((sym, false, true))
            }
            "struct_specifier" | "class_specifier" => {
                // Only emit definitions with a body (`field_declaration_list`), not forward decls or type refs
                node.child_by_field_id(ctx.ids.f_body)?;
                let raw_name = node
                    .child_by_field_id(ctx.ids.f_name)
                    .map(|n| ctx.text(n).trim())?;
                let name = strip_cpp_template_args(raw_name);
                if name.is_empty() || is_cpp_keyword(&name) {
                    return None;
                }
                let sym_kind = if kind == "class_specifier" {
                    SymbolKind::Class
                } else {
                    SymbolKind::Struct
                };
                let supers = extract_cpp_base_classes(node, ctx);
                Some((
                    make_sym(&name, sym_kind, start_line, end_line, true, supers, node, ctx),
                    true,
                    false,
                ))
            }
            "enum_specifier" => {
                node.child_by_field_id(ctx.ids.f_body)?;
                let raw_name = node
                    .child_by_field_id(ctx.ids.f_name)
                    .map(|n| ctx.text(n).trim())?;
                let name = strip_cpp_template_args(raw_name);
                if name.is_empty() || is_cpp_keyword(&name) {
                    return None;
                }
                Some((
                    make_sym(&name, SymbolKind::Enum, start_line, end_line, true, Vec::new(), node, ctx),
                    true,
                    false,
                ))
            }
            "namespace_definition" => {
                let raw_name = node
                    .child_by_field_id(ctx.ids.f_name)
                    .map(|n| ctx.text(n).trim())?;
                let name = strip_cpp_template_args(raw_name);
                if name.is_empty() || is_cpp_keyword(&name) {
                    return None;
                }
                Some((
                    make_sym(&name, SymbolKind::Module, start_line, end_line, true, Vec::new(), node, ctx),
                    true,
                    false,
                ))
            }
            _ => None,
        },
        Language::Ruby => match kind {
            "class" => {
                let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n).trim())?;
                let supers = extract_ruby_supertypes(node, ctx);
                Some((
                    make_sym(name, SymbolKind::Class, start_line, end_line, true, supers, node, ctx),
                    true,
                    false,
                ))
            }
            "module" => {
                let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n).trim())?;
                let supers = extract_ruby_supertypes(node, ctx);
                Some((
                    make_sym(name, SymbolKind::Module, start_line, end_line, true, supers, node, ctx),
                    true,
                    false,
                ))
            }
            "method" | "singleton_method" => {
                let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n).trim())?;
                let sym_kind = if ctx.scope_stack.is_empty() && !ruby_in_unnamed_class(node, ctx) {
                    SymbolKind::Function
                } else {
                    SymbolKind::Method
                };
                Some((
                    make_sym(name, sym_kind, start_line, end_line, !name.starts_with('_'), Vec::new(), node, ctx),
                    false,
                    true,
                ))
            }
            _ => None,
        },
        Language::Php => match kind {
            "class_declaration" => {
                let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n).trim())?;
                let supers = extract_php_supertypes(node, ctx);
                Some((
                    make_sym(name, SymbolKind::Class, start_line, end_line, true, supers, node, ctx),
                    true,
                    false,
                ))
            }
            "interface_declaration" => {
                let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n).trim())?;
                let supers = extract_php_supertypes(node, ctx);
                Some((
                    make_sym(name, SymbolKind::Interface, start_line, end_line, true, supers, node, ctx),
                    true,
                    false,
                ))
            }
            "trait_declaration" => {
                let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n).trim())?;
                let supers = extract_php_supertypes(node, ctx);
                Some((
                    make_sym(name, SymbolKind::Trait, start_line, end_line, true, supers, node, ctx),
                    true,
                    false,
                ))
            }
            "enum_declaration" => {
                let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n).trim())?;
                let supers = extract_php_supertypes(node, ctx);
                Some((
                    make_sym(name, SymbolKind::Enum, start_line, end_line, true, supers, node, ctx),
                    true,
                    false,
                ))
            }
            "function_definition" => {
                let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n).trim())?;
                Some((
                    make_sym(name, SymbolKind::Function, start_line, end_line, true, Vec::new(), node, ctx),
                    false,
                    true,
                ))
            }
            "method_declaration" => {
                let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n).trim())?;
                let txt = ctx.text(node).trim_start();
                let exported = !txt.starts_with("private") && !txt.starts_with("protected");
                Some((
                    make_sym(name, SymbolKind::Method, start_line, end_line, exported, Vec::new(), node, ctx),
                    false,
                    true,
                ))
            }
            "property_promotion_parameter" => {
                let raw = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n).trim())?;
                let name = raw.trim_start_matches('$');
                if !is_ident(name) {
                    return None;
                }
                let txt = ctx.text(node).trim_start();
                let exported = !txt.starts_with("private") && !txt.starts_with("protected");
                Some((
                    make_sym(name, SymbolKind::Field, start_line, end_line, exported, Vec::new(), node, ctx),
                    false,
                    false,
                ))
            }
            "enum_case" => {
                let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n).trim())?;
                Some((
                    make_sym(name, SymbolKind::Field, start_line, end_line, true, Vec::new(), node, ctx),
                    false,
                    false,
                ))
            }
            _ => None,
        },
        Language::Kotlin => extract_kotlin_symbol(node, kind, start_line, end_line, ctx),
        Language::Swift => extract_swift_symbol(node, kind, start_line, end_line, ctx),
        Language::PowerShell
        | Language::Shell
        | Language::Sql
        | Language::Markdown
        | Language::Unknown => None,
    }
}

/// `Array` / `Dictionary` for a Swift collection literal or sugared type (`[a, b]`, `[String]`,
/// `[K: V]`); `None` for anything else.
fn swift_collection_literal_type(raw: &str) -> Option<&'static str> {
    let inner = raw.trim().strip_prefix('[')?.strip_suffix(']')?;
    let mut depth = 0i32;
    let mut dict = false;
    for c in inner.chars() {
        match c {
            '[' | '(' | '<' | '{' => depth += 1,
            ']' | ')' | '>' | '}' => depth -= 1,
            ':' if depth == 0 => dict = true,
            _ => {}
        }
        if depth < 0 {
            // `[a][b]`: not one literal.
            return None;
        }
    }
    Some(if dict { "Dictionary" } else { "Array" })
}

pub(crate) fn clean_kotlin_swift_type_name(raw: &str) -> String {
    let stripped = strip_cpp_template_args(raw);
    let head = stripped.split('(').next().unwrap_or(&stripped).trim();
    let trimmed = head
        .trim_start_lit("inout ")
        .trim_start_lit("some ")
        .trim_start_lit("any ")
        .trim_start_lit("vararg ")
        .trim_end_matches(|c: char| matches!(c, '?' | '!' | ' '))
        .trim();
    let leaf = trimmed.rsplit('.').next().unwrap_or(trimmed).trim();
    if leaf.is_empty()
        || !is_ident(leaf)
        || matches!(
            leaf,
            "Unit"
                | "Nothing"
                | "Any"
                | "Void"
                | "Int"
                | "Long"
                | "Short"
                | "Byte"
                | "UInt"
                | "ULong"
                | "Float"
                | "Double"
                | "Boolean"
                | "Bool"
                | "Char"
                | "Character"
                | "String"
                | "Self"
        )
    {
        String::new()
    } else {
        leaf.to_string()
    }
}

fn clean_swift_type_name(raw: &str) -> String {
    clean_kotlin_swift_type_name(without_metatype(raw))
}

/// Swift: a type with the one that it stands in: `HTTPClient::Response` for `HTTPClient.Response?`.
/// `Array` for `[T]`, `Dictionary` for `[K: V]`.
pub(crate) fn swift_type_name(raw: &str) -> String {
    let plain = without_metatype(raw).trim().trim_start_lit("inout ").trim_end_matches(['?', '!']).trim();
    if let Some(list) = swift_collection_literal_type(plain) {
        return list.to_string();
    }
    if matches!(plain, "String" | "Int" | "UInt" | "Bool" | "Double" | "Float" | "Character") {
        return plain.to_string();
    }
    let name = clean_swift_type_name(raw);
    let path = strip_cpp_template_args(without_metatype(raw));
    let outer = path.rsplit_once('.').and_then(|(outer, _)| outer.rsplit(['.', ' ']).next()).filter(|outer| is_ident(outer));
    match outer {
        Some(outer) if !name.is_empty() => format!("{outer}::{name}"),
        _ => name,
    }
}

/// Swift: how a value is reached, for the resolver to follow: `self.provider.container()`. `T()` is
/// a new `T`, and also what `x as? T` gives.
fn swift_path(value: Node, ctx: &ExtractCtx) -> Option<String> {
    let ids = ctx.ids;
    let child = |field: u16| value.child_by_field_id(field);
    let made = |ty: Node| Some(swift_type_name(ctx.text(ty)).replace("::", ".") + "()").filter(|path| path != "()");
    // The value itself in `XCTUnwrap(value)` and `#require(value)`.
    let argument = || {
        let mut cursor = value.walk();
        let list = value.named_children(&mut cursor).last()?.named_child(0)?;
        swift_path(list.named_child(0)?.child_by_field_id(ctx.ids.f_value)?, ctx)
    };
    let path = match ctx.kind_of(value) {
        "try_expression" | "await_expression" => swift_path(child(ids.f_expr)?, ctx)?,
        "postfix_expression" => swift_path(child(ids.f_target)?, ctx)?,
        "tuple_expression" if value.named_child_count() == 1 => swift_path(child(ids.f_value)?, ctx)?,
        "self_expression" => "self".to_string(),
        "simple_identifier" => unquoted(ctx.text(value).trim()).to_string(),
        "array_literal" => "Array()".to_string(),
        "dictionary_literal" => "Dictionary()".to_string(),
        "line_string_literal" | "multi_line_string_literal" => "String()".to_string(),
        "integer_literal" => "Int()".to_string(),
        "boolean_literal" => "Bool()".to_string(),
        "as_expression" => made(child(ids.f_name)?)?,
        "constructor_expression" => made(child(ids.f_constructed_type)?)?,
        "nil_coalescing_expression" => {
            let instead = child(ids.f_if_nil).and_then(|n| swift_path(n, ctx)).filter(|path| swift_made_type(path).is_some());
            instead.or_else(|| swift_path(child(ids.f_value)?, ctx))?
        }
        "navigation_expression" => {
            let name = child(ids.f_suffix)?.child_by_field_id(ids.f_suffix)?;
            let name = Some(unquoted(ctx.text(name).trim())).filter(|name| is_ident(name))?;
            format!("{}.{name}", swift_path(child(ids.f_target)?, ctx)?)
        }
        "macro_invocation" if ctx.text(value).starts_with("#require(") => argument()?,
        "call_expression" => {
            let mut cursor = value.walk();
            let suffix = value.named_children(&mut cursor).last()?;
            let callee = value.named_child(0)?;
            if ctx.text(suffix).starts_with('[') {
                return None;
            }
            if ctx.text(callee) == "XCTUnwrap" {
                argument()?
            } else if matches!(ctx.kind_of(callee), "array_literal" | "dictionary_literal")
                || ctx.kind_of(callee) == "call_expression" && ctx.text(suffix).starts_with('{')
            {
                // `[T]()`, and `T(x) { .. }` is one call.
                swift_path(callee, ctx)?
            } else {
                swift_path(callee, ctx)? + "()"
            }
        }
        _ => return None,
    };
    (path.len() <= 160).then_some(path)
}

/// Swift: the type `A.B` when the path is a new object: `A.B()`, `A.B.init()`.
fn swift_made_type(path: &str) -> Option<&str> {
    let ty = path.strip_suffix("()")?;
    let ty = ty.strip_suffix(".init").unwrap_or(ty);
    let is_type = |name: &str| name.starts_with(|c: char| c.is_ascii_uppercase()) && is_ident(name);
    ty.split('.').all(is_type).then_some(ty)
}

/// Swift: what `let x = value` says about the type of `x`: `T` for `T(..)`, else the path to the value.
fn swift_value_type(value: Node, ctx: &ExtractCtx) -> Option<String> {
    let path = swift_path(value, ctx)?;
    match swift_made_type(&path) {
        Some(ty) => Some(swift_type_name(ty)).filter(|ty| !ty.is_empty()),
        None => Some(format!("{VALUE_PATH}{path}")),
    }
}

/// A local with the path to its value (`self.provider.container()`) as its type.
pub(crate) const VALUE_PATH: &str = "@path:";

/// Swift: a value of the type `Foo.Type` is the type `Foo` itself.
fn without_metatype(raw: &str) -> &str {
    let raw = raw.trim_end_matches(|c: char| matches!(c, '?' | '!') || c.is_whitespace());
    raw.strip_suffix(".Type").unwrap_or(raw)
}

fn kotlin_is_exported(node: Node, ctx: &ExtractCtx) -> bool {
    let mut cur = node.walk();
    for ch in node.named_children(&mut cur) {
        if ctx.kind_of(ch) == "modifiers" {
            let txt = ctx.text(ch);
            if txt.contains("private") {
                return false;
            }
            return true;
        }
    }
    true
}

fn extract_kotlin_supertypes(node: Node, ctx: &ExtractCtx) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = node.walk();
    for ch in node.named_children(&mut cur) {
        if ctx.kind_of(ch) == "delegation_specifiers" {
            let mut dcur = ch.walk();
            for dch in ch.named_children(&mut dcur) {
                if ctx.kind_of(dch) == "delegation_specifier" {
                    let raw = ctx.text(dch).trim();
                    let ty_part = raw.split(" by ").next().unwrap_or(raw).trim();
                    let clean = clean_kotlin_swift_type_name(ty_part);
                    if !clean.is_empty() && !out.contains(&clean) {
                        out.push(clean);
                    }
                }
            }
        }
    }
    out
}

fn extract_kotlin_symbol<'a, 't>(
    node: Node<'t>,
    kind: &str,
    start_line: usize,
    end_line: usize,
    ctx: &ExtractCtx<'a, 't>,
) -> Option<(ParsedSymbol, bool, bool)> {
    let exported = kotlin_is_exported(node, ctx);
    match kind {
        "class_declaration" => {
            let name_node = node.child_by_field_id(ctx.ids.f_name)?;
            let name = declared_name(ctx.text(name_node))?;
            let mut sym_kind = SymbolKind::Class;
            let mut cur = node.walk();
            for ch in node.children(&mut cur) {
                if ch.start_byte() >= name_node.start_byte() {
                    break;
                }
                let t = ctx.text(ch).trim();
                if t == "interface" {
                    sym_kind = SymbolKind::Interface;
                } else if t == "enum" || (ctx.kind_of(ch) == "modifiers" && t.contains("enum")) {
                    sym_kind = SymbolKind::Enum;
                }
            }
            let supers = extract_kotlin_supertypes(node, ctx);
            Some((
                make_sym(
                    name, sym_kind, start_line, end_line, exported, supers, node, ctx,
                ),
                true,
                false,
            ))
        }
        "object_declaration" => {
            let name = node
                .child_by_field_id(ctx.ids.f_name)
                .and_then(|n| declared_name(ctx.text(n)))?;
            let supers = extract_kotlin_supertypes(node, ctx);
            Some((
                make_sym(
                    name,
                    SymbolKind::Class,
                    start_line,
                    end_line,
                    exported,
                    supers,
                    node,
                    ctx,
                ),
                true,
                false,
            ))
        }
        "function_declaration" => {
            let name_node = node.child_by_field_id(ctx.ids.f_name)?;
            let mut name = declared_name(ctx.text(name_node));
            // Check for Kotlin extension receiver (`fun Buffer.commonCopyTo(...)` -> `Buffer::commonCopyTo`)
            let mut ext_recv: Option<String> = None;
            let mut cur = node.walk();
            for ch in node.named_children(&mut cur) {
                if ch.end_byte() > name_node.start_byte() {
                    break;
                }
                if matches!(
                    ctx.kind_of(ch),
                    "user_type" | "nullable_type" | "parenthesized_type"
                ) {
                    let mut ty = ctx.text(ch);
                    if name.is_none() {
                        // The syntax tree can have `ByteBuffer.copy` as the type and no name.
                        let (before, last) = ty.rsplit_once('.')?;
                        (ty, name) = (before, declared_name(last));
                    }
                    let clean = clean_kotlin_swift_type_name(ty);
                    if !clean.is_empty() {
                        ext_recv = Some(clean);
                    }
                }
            }
            let name = name?;
            // `fun <S : Sink> S.writeAll()` is one of `Sink`.
            let variables = if ext_recv.is_some() { kotlin_type_variables(node, ctx) } else { Vec::new() };
            let above = variables.iter().find(|(variable, above)| ext_recv.as_deref() == Some(*variable) && !above.is_empty());
            if let Some((_, above)) = above {
                ext_recv = Some(clean_kotlin_swift_type_name(above)).filter(|ty| !ty.is_empty()).or(ext_recv);
            }
            if let Some(recv_ty) = ext_recv {
                let mut sym = make_sym(
                    name,
                    SymbolKind::Method,
                    start_line,
                    end_line,
                    exported,
                    Vec::new(),
                    node,
                    ctx,
                );
                sym.qualified_name = format!("{}::{}", recv_ty, name);
                return Some((sym, false, true));
            }
            // `object : Job { override fun go() }`
            let in_object = ctx.parent_of(node).is_some_and(|body| ctx.kind_of(body) == "class_body");
            let sym_kind = if ctx.scope_stack.is_empty() && !in_object {
                SymbolKind::Function
            } else {
                SymbolKind::Method
            };
            Some((
                make_sym(
                    name,
                    sym_kind,
                    start_line,
                    end_line,
                    exported,
                    Vec::new(),
                    node,
                    ctx,
                ),
                false,
                true,
            ))
        }
        "secondary_constructor" => {
            let cls_name = ctx.scope_stack.last()?;
            Some((
                make_sym(
                    cls_name,
                    SymbolKind::Method,
                    start_line,
                    end_line,
                    exported,
                    Vec::new(),
                    node,
                    ctx,
                ),
                false,
                true,
            ))
        }
        "property_declaration" => {
            if !ctx.active_fn_stack.is_empty() {
                return None;
            }
            let (pname, _) = extract_kotlin_prop_name_and_type(node, ctx)?;
            let sym_kind = if ctx.scope_stack.is_empty() {
                SymbolKind::Variable
            } else {
                SymbolKind::Property
            };
            Some((
                make_sym(
                    &pname,
                    sym_kind,
                    start_line,
                    end_line,
                    exported,
                    Vec::new(),
                    node,
                    ctx,
                ),
                false,
                false,
            ))
        }
        "enum_entry" => {
            let mut cur = node.walk();
            let name = node
                .named_children(&mut cur)
                .find(|ch| ctx.kind_of(*ch) == "identifier")
                .and_then(|n| declared_name(ctx.text(n)))?;
            Some((
                make_sym(
                    name,
                    SymbolKind::Field,
                    start_line,
                    end_line,
                    true,
                    Vec::new(),
                    node,
                    ctx,
                ),
                false,
                false,
            ))
        }
        "type_alias" => {
            let mut cur = node.walk();
            let name = node
                .named_children(&mut cur)
                .find(|ch| ctx.kind_of(*ch) == "identifier")
                .and_then(|n| declared_name(ctx.text(n)))?;
            Some((
                make_sym(
                    name,
                    SymbolKind::TypeAlias,
                    start_line,
                    end_line,
                    exported,
                    Vec::new(),
                    node,
                    ctx,
                ),
                false,
                false,
            ))
        }
        _ => None,
    }
}

fn extract_kotlin_prop_name_and_type(node: Node, ctx: &ExtractCtx) -> Option<(String, String)> {
    let mut name = String::new();
    let mut ty = String::new();
    let mut cur = node.walk();
    for ch in node.named_children(&mut cur) {
        let ck = ctx.kind_of(ch);
        if ck == "variable_declaration" {
            let mut vcur = ch.walk();
            for vch in ch.named_children(&mut vcur) {
                let vk = ctx.kind_of(vch);
                if vk == "identifier" && name.is_empty() {
                    name = unquoted(ctx.text(vch).trim()).to_string();
                } else if matches!(vk, "user_type" | "nullable_type") && ty.is_empty() {
                    ty = clean_kotlin_swift_type_name(ctx.text(vch));
                }
            }
        } else if ty.is_empty() && matches!(ck, "call_expression" | "as_expression") {
            let made = kotlin_value_path(ch, ctx).filter(|path| path.starts_with(|c: char| c.is_ascii_uppercase()));
            ty = made.filter(|path| !path.contains('.')).unwrap_or_default();
        } else if ck == "object_literal" && ty.is_empty() {
            // `val timeout = object : AsyncTimeout() { .. }`
            if let [only] = extract_kotlin_supertypes(ch, ctx).as_slice() {
                ty = only.clone();
            }
        }
    }
    if is_ident(&name) {
        Some((name, ty))
    } else {
        None
    }
}

/// Whether a property has the name of the constructor parameter: `class Zip(sink: Sink) { val sink = Buffered(sink) }`.
fn kotlin_property_hides(parameter: Node, name: &str, ctx: &ExtractCtx) -> bool {
    if ctx.text(parameter).split_whitespace().take_while(|word| !word.contains(':')).any(|word| matches!(word, "val" | "var")) {
        return false;
    }
    let class = ctx.parent_of(parameter).and_then(|list| ctx.parent_of(list)).and_then(|constructor| ctx.parent_of(constructor));
    let body = class.and_then(|class| class.named_child(class.named_child_count().saturating_sub(1) as u32));
    let Some(body) = body.filter(|body| ctx.kind_of(*body) == "class_body") else { return false };
    let mut cursor = body.walk();
    let mut properties = body.named_children(&mut cursor).filter(|part| ctx.kind_of(*part) == "property_declaration");
    properties.any(|property| extract_kotlin_prop_name_and_type(property, ctx).is_some_and(|(of, _)| of == name))
}

/// The lambdas around a Kotlin value and the path to it (`with_kotlin_lambdas`).
pub(crate) fn lambdas_and_path(path: &str) -> (&str, &str) {
    path.strip_prefix('{').and_then(|path| path.split_once('}')).unwrap_or(("", path))
}

/// The steps to a Kotlin value: `Pipe` for `okio.Pipe(4) { .. }` and `Pipe(4).apply { .. }`,
/// `PipeBuilder.build()` for `PipeBuilder("a").build()`, `pipe.sink.buffer()`, `open()`, `read<Page>()`.
fn kotlin_value_path(value: Node, ctx: &ExtractCtx) -> Option<String> {
    let is_type = |name: &str| name.starts_with(|c: char| c.is_ascii_uppercase());
    let path = match ctx.kind_of(value) {
        "identifier" => Some(unquoted(ctx.text(value).trim())).filter(|name| is_ident(name))?.to_string(),
        "this_expression" => Some(ctx.text(value).trim()).filter(|this| *this == "this")?.to_string(),
        "parenthesized_expression" => kotlin_value_path(value.named_child(0)?, ctx)?,
        "unary_expression" if ctx.text(value).ends_with("!!") => kotlin_value_path(value.named_child(0)?, ctx)?,
        "binary_expression" => {
            // `find(name) ?: return null`
            let (left, right) = (value.named_child(0)?, value.named_child(1)?);
            matches!(ctx.kind_of(right), "return_expression" | "throw_expression").then_some(())?;
            kotlin_value_path(left, ctx)?
        }
        "as_expression" => {
            let ty = clean_kotlin_swift_type_name(ctx.text(value.named_child(1)?));
            Some(ty).filter(|ty| is_type(ty))?
        }
        "navigation_expression" => {
            let step = unquoted(ctx.text(value.named_child(1)?).trim());
            let on = kotlin_value_path(value.named_child(0)?, ctx)?;
            is_ident(step).then(|| format!("{on}.{step}"))?
        }
        "call_expression" => {
            let called = value.named_child(0)?;
            let path = kotlin_value_path(called, ctx)?;
            let (on, name) = path.rsplit_once('.').unwrap_or(("", &path));
            match name {
                // The call around the arguments of `make(1) { .. }`.
                _ if ctx.kind_of(called) == "call_expression" => path,
                "apply" | "also" if !on.is_empty() => on.to_string(),
                "let" | "run" | "use" | "with" if ctx.kind_of(value.named_child(value.named_child_count() as u32 - 1)?) == "annotated_lambda" => return None,
                _ if is_type(name) => name.to_string(),
                _ => {
                    let mut cursor = value.walk();
                    let given = value.named_children(&mut cursor).find(|part| ctx.kind_of(*part) == "type_arguments");
                    let given = given.filter(|given| given.named_child_count() == 1).map(|given| clean_kotlin_swift_type_name(ctx.text(given).trim_matches(['<', '>'])));
                    match given.filter(|ty| is_type(ty)) {
                        Some(ty) => format!("{path}<{ty}>()"),
                        None => format!("{path}()"),
                    }
                }
            }
        }
        _ => return None,
    };
    (path.len() < 200).then_some(path)
}

/// Before the name of a Kotlin property without a written type, for the path to its value.
pub(crate) const KOTLIN_VALUE: &str = "@is:";

/// Before the type that a function is called on, for what it hands to the lambda in its last parameter.
pub(crate) const KOTLIN_LAMBDA: &str = "@klp:";

/// Before what a Kotlin `typealias` of a function type says (`kotlin_function_type`).
pub(crate) const KOTLIN_FUNCTION_TYPE: &str = "|";

/// `Context|Reply,?` for `suspend Context.(reply: Reply, T) -> Unit`: what a lambda of that Kotlin type runs on, and
/// what it gets. `^` stands for the type variable `extended`: the type that the function is called on.
fn kotlin_function_type(ty: Node, extended: Option<&str>, variables: &[(&str, &str)], ctx: &ExtractCtx) -> Option<String> {
    let mut ty = ty;
    while matches!(ctx.kind_of(ty), "nullable_type" | "parenthesized_type") {
        ty = ty.named_child(0)?;
    }
    let mut cursor = ty.walk();
    let parts: Vec<Node> = Some(ty).filter(|ty| ctx.kind_of(*ty) == "function_type")?.named_children(&mut cursor).collect();
    let name = |ty: Node| {
        // `suspend Context`
        let modifiers = ty.named_child(0).filter(|part| ctx.kind_of(*part) == "type_modifiers");
        let ty = ctx.source[modifiers.map_or(ty.start_byte(), |part| part.end_byte())..ty.end_byte()].trim().trim_end_matches('?');
        if extended == Some(ty) {
            return "^".to_string();
        }
        let ty = variables.iter().find(|(name, _)| *name == ty).map_or(ty, |(_, above)| *above);
        Some(clean_kotlin_swift_type_name(ty)).filter(|ty| !ty.is_empty()).unwrap_or_else(|| "?".to_string())
    };
    let given = parts.iter().position(|part| ctx.kind_of(*part) == "function_type_parameters")?;
    let runs_on = parts[..given].iter().find(|part| ctx.kind_of(**part) != "type_modifiers").map_or(String::new(), |ty| {
        // Many classes have a `Config`: `Token.Config` stays whole.
        let whole = ctx.text(*ty).split('<').next().unwrap_or("").rsplit(' ').next().unwrap_or("");
        let is_whole = whole.contains('.') && whole.split('.').all(|part| is_ident(part) && part.starts_with(|c: char| c.is_ascii_uppercase()));
        if is_whole { whole.to_string() } else { name(*ty) }
    });
    let mut cursor = parts[given].walk();
    let gets = parts[given].named_children(&mut cursor).map(|part| {
        name(if ctx.kind_of(part) == "parameter" { part.named_child(part.named_child_count() as u32 - 1).unwrap_or(part) } else { part })
    });
    let gets = gets.collect::<Vec<_>>().join(",");
    (runs_on.len() + gets.len() > 0).then(|| format!("{runs_on}|{gets}"))
}

/// The type variables that a Kotlin declaration has of its own, each with the type it is below.
fn kotlin_type_variables<'a>(of: Node, ctx: &ExtractCtx<'a, '_>) -> Vec<(&'a str, &'a str)> {
    let mut cursor = of.walk();
    let Some(list) = of.named_children(&mut cursor).find(|part| ctx.kind_of(*part) == "type_parameters") else { return Vec::new() };
    let mut cursor = list.walk();
    let parts = list.named_children(&mut cursor).map(|one| ctx.text(one).split_once(':').unwrap_or((ctx.text(one), "")));
    parts.map(|(name, above)| (name.trim().rsplit(' ').next().unwrap_or(""), above.trim())).collect()
}

/// `+Request` and `|Reply,?` for `fun <T> Request.send(block: suspend (reply: Reply, T) -> Unit)`: a Kotlin function,
/// and the lambda that it takes last (`kotlin_function_type`), or `=Handler` when that may be a `typealias`. `+` stands
/// before the type of an extension, `*` for any type.
fn kotlin_lambda_gets(function: Node, qname: &str, ctx: &ExtractCtx) -> Option<(String, String)> {
    let mut cursor = function.walk();
    let parts: Vec<Node> = function.named_children(&mut cursor).collect();
    let is_type = |part: &Node| matches!(ctx.kind_of(*part), "user_type" | "nullable_type" | "parenthesized_type");
    let given = parts.iter().position(|part| ctx.kind_of(*part) == "function_value_parameters")?;
    let mut cursor = parts[given].walk();
    let last = parts[given].named_children(&mut cursor).filter(|part| ctx.kind_of(*part) == "parameter").last()?;
    let ty = last.named_child(last.named_child_count() as u32 - 1)?;
    let extended = parts[..given].iter().find(|part| is_type(part)).map(|part| ctx.text(*part).trim().trim_end_matches('?'));
    let around = ctx.ancestors.iter().rev().map(|(node, ..)| *node).take(12).filter(|node| ctx.kind_of(*node) == "class_declaration");
    let own = kotlin_type_variables(function, ctx);
    let variables: Vec<(&str, &str)> = own.into_iter().chain(around.flat_map(|class| kotlin_type_variables(class, ctx))).collect();
    let alias = || {
        let name = Some(ctx.text(ty).trim().trim_end_matches('?').split('<').next()?).filter(|name| is_ident(name) && !is_kotlin_basic_type(name))?;
        (!variables.iter().any(|(variable, _)| *variable == name)).then(|| format!("={name}"))
    };
    let of_any = extended.filter(|ty| variables.iter().any(|(name, _)| name == ty));
    let takes = kotlin_function_type(ty, of_any, &variables, ctx).or_else(alias)?;
    let owner = qname.rsplit_once_cc().map_or("", |(owner, _)| owner);
    let on = match extended {
        Some(_) if of_any.is_some() => "*".to_string(),
        Some(_) => format!("+{owner}"),
        None => owner.to_string(),
    };
    Some((on, takes))
}

pub(crate) fn is_kotlin_basic_type(name: &str) -> bool {
    matches!(
        name,
        "String" | "Int" | "Long" | "Short" | "Byte" | "Boolean" | "Char" | "Float" | "Double" | "Any" | "Unit" | "CharSequence" | "Throwable"
            | "ByteArray" | "CharArray" | "IntArray" | "Array" | "List" | "Map" | "Set" | "Collection" | "Iterable" | "Sequence"
    )
}

/// The path to a Kotlin value with the lambdas around it in front: `{get,app/routing}call` for `call` in
/// `app.routing { get { call.reply() } }`, as `call` may belong to what one of them runs on. The lambdas are below number
/// `at` of the ancestors, the nearest first. The name of a local that is declared before has none.
fn with_kotlin_lambdas(path: String, ctx: &ExtractCtx, at: usize) -> String {
    let first = &path[..path.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(path.len())];
    if first == "it" || !first.starts_with(|c: char| c.is_ascii_lowercase() || c == '_') {
        return path;
    }
    // Another lambda may have a local of that name.
    let line = ctx.ancestors.last().map_or(0, |(node, ..)| node.start_position().row + 1);
    let is_local = |scope: &str| {
        let Some(&at) = ctx.local_binding_index.get(scope).and_then(|names| names.get(first)) else { return false };
        let is_in = |&(from, to): &(usize, usize)| from <= line && line <= to;
        let types = &ctx.local_bindings[at].2;
        match ctx.binding_lines.get(&at).filter(|_| !types.starts_with(NEXT_BINDING)) {
            Some(lines) => is_in(lines) || ctx.same_type_lines.iter().any(|(of, lines)| *of == at && is_in(lines)),
            None => type_on_line(types, line).is_some(),
        }
    };
    let caller = ctx.current_caller();
    let around = std::iter::successors(Some(caller.as_str()), |scope| scope.rsplit_once_cc().map(|(around, _)| around));
    // The methods of an object see the locals of the function around it.
    let is_outer = || ctx.active_fn_stack.iter().any(|function| is_local(function));
    if first != "this" && (is_local(CPP_LOOSE_BLOCK) || is_outer()) || around.into_iter().any(is_local) {
        return path;
    }
    let mut lambdas: Vec<String> = Vec::new();
    for at in (0..at.min(ctx.ancestors.len())).rev() {
        match ctx.kind_of(ctx.ancestors[at].0) {
            "function_declaration" | "class_body" | "secondary_constructor" | "anonymous_initializer" => break,
            "lambda_literal" => lambdas.extend(kotlin_lambda_call(ctx, at)),
            _ => {}
        }
        if lambdas.len() == 3 {
            break;
        }
    }
    if lambdas.is_empty() { path } else { format!("{{{}}}{path}", lambdas.join(",")) }
}

/// `client/get` for the lambda of `client.get("/") { .. }`, which is number `at` in the ancestors, and `call/with` for that of
/// `with(call) { .. }`. None for one that runs on what the code around it runs on.
fn kotlin_lambda_call(ctx: &ExtractCtx, at: usize) -> Option<String> {
    let called = kotlin_lambda_callee(ctx, at)?;
    let is_step = ctx.kind_of(called) == "navigation_expression";
    let name = if is_step { called.named_child(called.named_child_count() as u32 - 1)? } else { called };
    let name = Some(unquoted(ctx.text(name).trim())).filter(|name| is_ident(name))?;
    let on = match name {
        "let" | "also" | "use" | "takeIf" | "takeUnless" | "forEach" | "map" | "repeat" => return None,
        "with" if !is_step => {
            let call = called.parent()?;
            let mut cursor = call.walk();
            let given = call.named_children(&mut cursor).find(|part| ctx.kind_of(*part) == "value_arguments")?;
            kotlin_value_path(given.named_child(0)?.named_child(0)?, ctx)
        }
        _ if !is_step => return Some(name.to_string()),
        _ => kotlin_value_path(called.named_child(0)?, ctx),
    };
    let on = on.filter(|on| on.len() <= 60).map_or("?".to_string(), |on| on.replace('.', "/"));
    Some(format!("{on}/{name}"))
}

/// The path to what a Kotlin lambda gets: `request.send(0)` for `reply` in `request.send { reply -> .. }`, `request` for
/// `it` in `request.let { it.close() }`. The lambda is number `at` in the ancestors.
fn kotlin_lambda_path(ctx: &ExtractCtx, at: usize, index: &str) -> Option<String> {
    let called = kotlin_lambda_callee(ctx, at)?;
    let is_step = ctx.kind_of(called) == "navigation_expression";
    let name = if is_step { called.named_child(called.named_child_count() as u32 - 1)? } else { called };
    let name = Some(unquoted(ctx.text(name).trim())).filter(|name| is_ident(name))?;
    let on = called.named_child(0).filter(|_| is_step).map(|on| kotlin_value_path(on, ctx));
    match (name, on) {
        ("let" | "also" | "use" | "takeIf" | "takeUnless", Some(on)) => on.map(|on| with_kotlin_lambdas(on, ctx, at)),
        (_, Some(Some(on))) => Some(with_kotlin_lambdas(format!("{on}.{name}({index})"), ctx, at)),
        // What it is called on is not known.
        (_, Some(None)) => Some(format!("?.{name}({index})")),
        (_, None) => Some(format!("{name}({index})")),
    }
}

/// `it` in a Kotlin lambda that names no parameter.
fn bind_kotlin_it(ctx: &mut ExtractCtx) {
    let mut lambda = None;
    for (at, &(node, ..)) in ctx.ancestors.iter().enumerate().rev() {
        match ctx.kind_of(node) {
            "function_declaration" | "class_body" | "anonymous_function" => return,
            "lambda_literal" => {
                let named = node.named_child(0).filter(|first| ctx.kind_of(*first) == "lambda_parameters");
                match named.map(|named| ctx.text(named)) {
                    None => {
                        lambda = Some((at, node));
                        break;
                    }
                    Some(names) if names.split([',', ':']).any(|name| name.trim() == "it") => return,
                    Some(_) => {}
                }
            }
            _ => {}
        }
    }
    let Some((at, node)) = lambda.filter(|(_, node)| ctx.kotlin_its.insert(node.id())) else { return };
    let lines = (node.start_position().row + 1, node.end_position().row + 1);
    let ty = kotlin_lambda_path(ctx, at, "it").map_or(String::new(), |path| format!("{VALUE_PATH}{path}"));
    let scope = if ctx.active_fn_stack.is_empty() { CPP_LOOSE_BLOCK.to_string() } else { ctx.current_caller() };
    // Two lambdas on one line: `all.map { it.name() }.filter { it.any() }`.
    let known = ctx.local_binding_index.get(&scope).and_then(|names| names.get("it"));
    let is_shared = known.is_some_and(|known| ctx.local_bindings[*known].2.contains(&on_lines(lines, "")));
    let ty = if is_shared { ctx.untyped().to_string() } else { ty };
    ctx.bind_on_these(scope, "it", &ty, lines, false);
}

/// `Codec` for `fun codec(key: Key = newKey()) = Codec(key)`, a Kotlin function that declares no type.
fn kotlin_made_type(function: Node, ctx: &ExtractCtx) -> Option<String> {
    let mut cursor = function.walk();
    let after = function.named_children(&mut cursor).skip_while(|part| ctx.kind_of(*part) != "function_value_parameters").nth(1);
    let body = after.filter(|part| ctx.kind_of(*part) == "function_body" && ctx.text(*part).starts_with('='))?;
    let value = body.named_child(0).filter(|value| matches!(ctx.kind_of(*value), "call_expression" | "as_expression"))?;
    kotlin_value_path(value, ctx).filter(|path| path.starts_with(|c: char| c.is_ascii_uppercase()) && !path.contains('.'))
}

/// Kotlin: `is Zip -> value.open()` and `if (value is Zip) value.open()`. The variable has the type there.
/// `if (value !is Zip) return`: after it.
fn narrow_kotlin_type<'a, 't>(node: Node<'t>, ctx: &mut ExtractCtx<'a, 't>) {
    let part = |of: Node<'t>, at: usize| of.named_child(at as u32);
    let rows = |of: Node<'t>| (of.start_position().row + 1, of.end_position().row + 1);
    let is_not = |test: Node<'t>, from: usize| ctx.source[from..test.end_byte()].trim_start().starts_with("!is");
    let narrowed = if ctx.kind_of(node) == "when_entry" {
        let Some(subject) = ctx.parent_of(node).and_then(|when| part(when, 0)).filter(|n| ctx.kind_of(*n) == "when_subject") else { return };
        let Some(test) = part(node, 0).filter(|n| ctx.kind_of(*n) == "type_test") else { return };
        // `is Zip, is Zap ->` is neither one for sure.
        let mut cursor = node.walk();
        let conditions = node.children(&mut cursor).take_while(|n| ctx.kind_of(*n) != "->").filter(|n| n.is_named()).count();
        if is_not(test, test.start_byte()) || conditions != 1 {
            return;
        }
        let name = part(subject, 0).map(|n| if ctx.kind_of(n) == "variable_declaration" { part(n, 0).unwrap_or(n) } else { n });
        name.zip(part(test, 0)).map(|(name, ty)| (name, ty, rows(node)))
    } else {
        let (Some(name), Some(ty)) = (part(node, 0), part(node, 1)) else { return };
        let is_not = is_not(node, name.end_byte());
        let mut test = node;
        let mut lines = None;
        while let Some(outer) = ctx.parent_of(test) {
            match ctx.kind_of(outer) {
                "parenthesized_expression" => {}
                "binary_expression" => {
                    let is_and = outer.child(1).is_some_and(|sign| ctx.text(sign) == "&&");
                    let is_or = outer.child(1).is_some_and(|sign| ctx.text(sign) == "||");
                    if !(if is_not { is_or } else { is_and }) {
                        break;
                    }
                    // `value is Zip && value.open()`
                    lines = Some(rows(outer));
                }
                "when_entry" if !is_not && part(outer, 0).is_some_and(|first| first.id() == test.id()) => lines = Some(rows(outer)),
                "if_expression" if part(outer, 0).is_some_and(|first| first.id() == test.id()) => {
                    let (Some(then), other) = (part(outer, 1), part(outer, 2)) else { break };
                    if !is_not {
                        // `if (value is Zip) value.open() else value.shut()` on one line.
                        let is_apart = other.is_none_or(|other| rows(other).1 > rows(then).1);
                        lines = is_apart.then(|| (rows(node).0, rows(then).1));
                    } else if other.is_none() {
                        let last = if ctx.kind_of(then) == "block" { part(then, then.named_child_count().saturating_sub(1)) } else { Some(then) };
                        let leaves = last.is_some_and(|last| {
                            matches!(ctx.text(last).split(|c: char| !c.is_alphanumeric()).next(), Some("return" | "throw" | "continue" | "break"))
                        });
                        let block = ctx.parent_of(outer).filter(|_| leaves);
                        lines = block.map(|block| (rows(outer).1 + 1, rows(block).1)).filter(|(from, to)| from <= to);
                    }
                    break;
                }
                _ => break,
            }
            test = outer;
        }
        lines.map(|lines| (name, ty, lines))
    };
    let Some((name, ty, lines)) = narrowed.filter(|(name, ..)| ctx.kind_of(*name) == "identifier") else { return };
    let (name, ty) = (unquoted(ctx.text(name).trim()), clean_kotlin_swift_type_name(ctx.text(ty)));
    if is_ident(name) && !ty.is_empty() {
        let scope = if ctx.active_fn_stack.is_empty() { CPP_LOOSE_BLOCK.to_string() } else { ctx.current_caller() };
        ctx.bind_on_these(scope, name, &ty, lines, true);
    }
}

/// `(a, b)`, `a: Foo, b ->`, `for (a in list)`
fn bind_kotlin_names<'a, 't>(node: Node<'t>, ctx: &mut ExtractCtx<'a, 't>) {
    let mut cursor = node.walk();
    for part in node.named_children(&mut cursor) {
        match ctx.kind_of(part) {
            "variable_declaration" => {
                if let Some((name, ty)) = extract_kotlin_param_name_and_type(part, ctx) {
                    ctx.bind_local(&name, ty);
                }
            }
            "multi_variable_declaration" => bind_kotlin_names(part, ctx),
            _ => {}
        }
    }
}

fn extract_kotlin_param_name_and_type(node: Node, ctx: &ExtractCtx) -> Option<(String, String)> {
    let mut name = String::new();
    let mut ty = String::new();
    let mut cur = node.walk();
    for ch in node.named_children(&mut cur) {
        let ck = ctx.kind_of(ch);
        if ck == "identifier" && name.is_empty() {
            name = unquoted(ctx.text(ch).trim()).to_string();
        } else if matches!(ck, "user_type" | "nullable_type") && ty.is_empty() {
            ty = clean_kotlin_swift_type_name(ctx.text(ch));
        }
    }
    if is_ident(&name) {
        Some((name, ty))
    } else {
        None
    }
}

/// The type of a function's parameter. A function, and the many values of a `vararg`, have none with a name.
fn kotlin_param_type(node: Node, ctx: &ExtractCtx) -> String {
    let ty = node.named_child(node.named_child_count().saturating_sub(1) as u32);
    let ty = ty.filter(|ty| matches!(ctx.kind_of(*ty), "user_type" | "nullable_type"));
    let is_many = node.prev_named_sibling().is_some_and(|before| ctx.kind_of(before) == "parameter_modifiers" && ctx.text(before).contains("vararg"));
    // `Array<Url>` is no `Url`.
    ty.filter(|_| !is_many).map_or(String::new(), |ty| clean_type_name(ctx.text(ty).split('<').next().unwrap_or_default()))
}

fn extract_kotlin_call<'a, 't>(node: Node<'t>, arg_count: Option<u8>, ctx: &mut ExtractCtx<'a, 't>) {
    let Some(first) = node.named_child(0) else {
        return;
    };
    let fk = ctx.kind_of(first);
    if fk == "navigation_expression" {
        let mut cur = first.walk();
        let parts: Vec<Node> = first.named_children(&mut cur).collect();
        if parts.len() >= 2 {
            let target_n = plain_kotlin_value(parts[0], ctx);
            let suffix_n = parts[parts.len() - 1];
            let callee = ctx
                .text(suffix_n)
                .trim()
                .trim_start_matches('.')
                .trim_start_lit("?.")
                .trim();
            let call_line = suffix_n.start_position().row + 1;
            let recv_raw = plain_kotlin_text(target_n, ctx);
            let recv_raw = recv_raw.trim();
            let recv = if matches!(recv_raw, "this" | "super") {
                recv_raw.to_string()
            } else if let Some(literal) = literal_receiver(target_n, ctx) {
                literal
            } else if ctx.kind_of(target_n) == "index_expression" {
                ELEMENT_RECEIVER.to_string()
            } else {
                clean_java_csharp_receiver(recv_raw)
            };
            // `(buffer as Source).buffer().peek()`: the receiver is the result of `buffer()`,
            // marked `buffer()` as in Java so the resolver never reads it as a local `buffer`,
            // after the inner call's own receiver when it is a name (`Source.buffer()`), so the
            // result is typed from that type's method.
            // `Buffer().writeUtf8(..)` constructs a `Buffer`: that receiver stays the type name.
            let recv = if ctx.kind_of(target_n) == "call_expression"
                && is_ident(&recv)
                && recv.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
            {
                let inner_recv = target_n
                    .named_child(0)
                    .filter(|n| ctx.kind_of(*n) == "navigation_expression")
                    .and_then(|nav| nav.named_child(0))
                    .map(|t| {
                        let raw = plain_kotlin_text(t, ctx);
                        let raw = raw.trim();
                        if matches!(raw, "this" | "super") { raw.to_string() } else { clean_java_csharp_receiver(raw) }
                    })
                    .filter(|r| !r.is_empty() && r.split('.').all(is_ident));
                match inner_recv {
                    Some(ir) => format!("{ir}.{recv}()"),
                    None => format!("{recv}()"),
                }
            } else {
                recv
            };
            // `client.open().first.run()` is on `open.first` here.
            let path = kotlin_value_path(target_n, ctx).filter(|_| !recv.is_empty()).and_then(|path| {
                let is_plain = path == recv || !path.contains(['.', '<']);
                let path = with_kotlin_lambdas(path, ctx, ctx.ancestors.len().saturating_sub(1));
                (!is_plain || path.starts_with('{')).then_some(path)
            });
            let recv = match path {
                Some(path) if !recv.starts_with('@') => format!("{recv}{RECEIVER_PATH}{path}"),
                _ => with_own_path(recv, recv_raw),
            };
            if let Some(callee) = declared_name(callee) {
                if first_name(ctx.text(target_n)) == Some("it") {
                    bind_kotlin_it(ctx);
                }
                ctx.calls.push(ParsedCall {
                    caller_qualified_name: ctx.current_caller(),
                    receiver: Some(if recv.is_empty() { LOST_RECEIVER.to_string() } else { recv }),
                    callee_name: callee.to_string(),
                    line: call_line,
                    arg_count,
                    labels: kotlin_args(node, ctx),
                });
            }
        }
        return;
    }
    if let Some(callee) = declared_name(ctx.text(first)) {
        let is_ctor = is_ident(callee) && callee.starts_with(|c: char| c.is_ascii_uppercase());
        let receiver = if is_ctor {
            Some("@new".to_string())
        } else {
            kotlin_implicit_receivers(ctx).map(|c| format!("@kl:{c}"))
        };
        ctx.calls.push(ParsedCall {
            caller_qualified_name: ctx.current_caller(),
            receiver,
            callee_name: callee.to_string(),
            line: first.start_position().row + 1,
            arg_count,
            labels: kotlin_args(node, ctx),
        });
    }
}

/// The arguments of a Kotlin call that show their type or have a name, for `kotlin_overload`.
fn kotlin_args<'t>(call: Node<'t>, ctx: &ExtractCtx<'_, 't>) -> Option<Box<str>> {
    let mut args = String::new();
    // How many came before the first one that shows something.
    let mut unknown = 0;
    let mut add = |name: Option<&str>, value: Option<Node<'t>>| {
        let shown = value.and_then(|value| match ctx.kind_of(value) {
            "call_expression" => made_kotlin_class(value, ctx),
            "identifier" => ctx.lookup_local_type(ctx.text(value)).and_then(|ty| crate::kotlin_overload::typed(&ty)),
            "lambda_literal" => Some(crate::kotlin_overload::lambda_shape(false, named_parameters(value, ctx))),
            "annotated_lambda" => {
                let lambda = value.named_child(value.named_child_count().saturating_sub(1) as u32)?;
                Some(crate::kotlin_overload::lambda_shape(true, named_parameters(lambda, ctx)))
            }
            _ => None,
        });
        let shape = shown.as_deref().unwrap_or_else(|| value.map_or("?", |value| crate::kotlin_overload::shape(ctx.kind_of(value), ctx.text(value))));
        if args.is_empty() {
            if name.is_none() && shape == "?" {
                unknown += 1;
                return;
            }
            args.reserve(32);
            args.push_str(crate::kotlin_overload::KOTLIN_ARGS);
            (0..unknown).for_each(|_| args.push_str("?,"));
        } else {
            args.push(',');
        }
        if let Some(name) = name {
            args.push_str(name);
            args.push('=');
        }
        args.push_str(shape);
    };
    // `get("/a") { }` is a call around `get("/a")`.
    let is_called = |outer: &Node| ctx.kind_of(*outer) == "call_expression" && outer.start_byte() == call.start_byte();
    let outer = ctx.parent_of(call).filter(is_called);
    let mut add_arg = |arg: Node<'t>| {
        if ctx.kind_of(arg) == "annotated_lambda" {
            return add(None, Some(arg));
        }
        let count = arg.named_child_count() as u32;
        let last = arg.named_child(count.saturating_sub(1));
        let first = if count > 1 && ctx.text(arg).contains('=') { arg.named_child(0) } else { None };
        let name = first.filter(|name| ctx.kind_of(*name) == "identifier");
        add(name.map(|name| ctx.text(name)), last);
    };
    for part in [Some(call), outer].into_iter().flatten() {
        // The first child is what is called.
        for given in (1..part.named_child_count() as u32).filter_map(|at| part.named_child(at)) {
            match ctx.kind_of(given) {
                "annotated_lambda" => add_arg(given),
                "value_arguments" => {
                    let is_arg = |arg: &Node| ctx.kind_of(*arg) == "value_argument";
                    // A walk costs more than to count a few children.
                    if given.named_child_count() < 5 {
                        (0..given.named_child_count() as u32).filter_map(|at| given.named_child(at)).filter(is_arg).for_each(&mut add_arg);
                    } else {
                        given.named_children(&mut given.walk()).filter(is_arg).for_each(&mut add_arg);
                    }
                }
                _ => {}
            }
        }
    }
    Some(args).filter(|args| !args.is_empty()).map(Into::into)
}

/// How many parameters a Kotlin lambda names: two for `{ (a, b), c -> .. }`.
fn named_parameters(lambda: Node, ctx: &ExtractCtx) -> usize {
    let first = lambda.named_child(0).filter(|first| ctx.kind_of(*first) == "lambda_parameters");
    first.map_or(0, |names| {
        let mut cursor = names.walk();
        let found = names.named_children(&mut cursor).filter(|name| ctx.kind_of(*name).ends_with("variable_declaration")).count();
        found
    })
}

/// The class that `Url("..")`, `web.Url("..")` or `Provider(1) { .. }` makes one of.
fn made_kotlin_class(call: Node, ctx: &ExtractCtx) -> Option<String> {
    let mut called = call.named_child(0)?;
    if ctx.kind_of(called) == "call_expression" {
        called = called.named_child(0)?;
    }
    let is_name = matches!(ctx.kind_of(called), "identifier" | "navigation_expression");
    crate::kotlin_overload::made(ctx.text(called)).filter(|_| is_name)
}

/// `Pipe()` for `Pipe().apply { .. }`, which gives what it is called on, and for `(Pipe()!!)`.
fn plain_kotlin_value<'t>(value: Node<'t>, ctx: &ExtractCtx<'_, 't>) -> Node<'t> {
    let Some(first) = value.named_child(0) else { return value };
    let is_plain = |inner: &Node| matches!(ctx.kind_of(*inner), "identifier" | "call_expression" | "navigation_expression");
    let inner = match ctx.kind_of(value) {
        "parenthesized_expression" => Some(plain_kotlin_value(first, ctx)).filter(is_plain),
        "unary_expression" if ctx.text(value).ends_with("!!") => Some(first),
        "call_expression" if ctx.kind_of(first) == "navigation_expression" && first.named_child_count() == 2 => {
            let gives_it = first.named_child(1).is_some_and(|name| matches!(ctx.text(name), "apply" | "also" | "takeIf" | "takeUnless"));
            let has_lambda = value.named_child(1).is_some_and(|given| ctx.kind_of(given) == "annotated_lambda");
            first.named_child(0).filter(|_| gives_it && has_lambda)
        }
        _ => None,
    };
    inner.map_or(value, |inner| plain_kotlin_value(inner, ctx))
}

/// The text of a value without the lambdas and type arguments of its calls: `client.get("/")` for
/// `client.get<Page>("/") { accept(Json) }`, and `make()` for `make { .. }`.
fn plain_kotlin_text<'a, 't>(value: Node<'t>, ctx: &ExtractCtx<'a, 't>) -> std::borrow::Cow<'a, str> {
    let value = plain_kotlin_value(value, ctx);
    let text = ctx.text(value);
    let kind = ctx.kind_of(value);
    let first = value.named_child(0).filter(|_| text.contains(['{', '<', '!']) && matches!(kind, "navigation_expression" | "call_expression"));
    let Some(first) = first else { return text.into() };
    let mut plain = plain_kotlin_text(first, ctx).into_owned();
    if kind == "navigation_expression" {
        plain.push_str(&ctx.source[first.end_byte()..value.end_byte()]);
        return plain.into();
    }
    let mut cursor = value.walk();
    let given = value.named_children(&mut cursor).find(|part| ctx.kind_of(*part) == "value_arguments");
    // `make(1) { .. }` is a call of `make(1)`.
    plain.push_str(given.map_or(if ctx.kind_of(first) == "call_expression" { "" } else { "()" }, |given| ctx.text(given)));
    plain.into()
}

/// What the current Kotlin call can be on without saying it, innermost first: the callees of at most two trailing
/// lambdas around it (`routing { param("x") { get { } } }` gives `param,routing` for `get`), and `?` for any other
/// lambda. `pipe.apply { .. }` runs on the `pipe`: `pipe/apply`. `Page/this` when `this` is a `Page`, by a check or by
/// the class around a property or an extension. Stops at the declaration around it.
fn kotlin_implicit_receivers(ctx: &ExtractCtx) -> Option<String> {
    let anc = &ctx.ancestors;
    let mut out = String::new();
    let add = |out: &mut String, on: &str| {
        if !out.is_empty() {
            out.push(',');
        }
        out.push_str(on);
    };
    let mut found = 0;
    let mut i = anc.len().saturating_sub(1);
    let mut of_property = None;
    while i >= 1 && found < 2 {
        i -= 1;
        let k = ctx.kind_of(anc[i].0);
        if k == "property_declaration" {
            of_property = anc[i].0.named_child(0).filter(|ty| matches!(ctx.kind_of(*ty), "user_type" | "nullable_type"));
        }
        if matches!(k, "function_declaration" | "class_body" | "secondary_constructor" | "anonymous_initializer") {
            break;
        }
        if matches!(k, "when_entry" | "if_expression") {
            if let Some(class) = kotlin_checked_this(ctx, i) {
                add(&mut out, &format!("{class}/this"));
            }
        }
        if k != "lambda_literal" {
            continue;
        }
        let Some(f) = kotlin_lambda_callee(ctx, i) else {
            add(&mut out, "?");
            found += 1;
            continue;
        };
        let name_node = if ctx.kind_of(f) == "navigation_expression" {
            f.named_child(f.named_child_count().saturating_sub(1) as u32)
        } else {
            Some(f)
        };
        let Some(nn) = name_node else { continue };
        let name = ctx.text(nn).trim().trim_start_lit("?.").trim_start_matches('.').trim();
        if !is_ident(name) {
            continue;
        }
        let on_value = Some(name).filter(|name| matches!(*name, "apply" | "run" | "with")).and_then(|_| kotlin_lambda_call(ctx, i));
        add(&mut out, on_value.as_deref().filter(|call| !call.starts_with('?')).unwrap_or(name));
        found += 1;
    }
    let extended = of_property.filter(|_| ctx.active_fn_stack.is_empty()).map(|ty| clean_kotlin_swift_type_name(ctx.text(ty)));
    let is_of_class = |function: &String| {
        let parts = ctx.scope_stack.iter();
        parts.fold(Some(function.as_str()), |rest, class| rest?.strip_prefix(class.as_str())?.strip_prefix("::")).is_some()
    };
    if let Some(class) = extended.filter(|class| !class.is_empty()) {
        add(&mut out, &format!("{class}/this"));
    } else if !ctx.scope_stack.is_empty() && !ctx.active_fn_stack.last().is_some_and(is_of_class) {
        add(&mut out, &format!("{}/this", ctx.scope_stack.join("::")));
    }
    Some(out).filter(|out| !out.is_empty())
}

/// `Page` in `when (this) { is Page -> .. }` and in `if (this is Page) { .. }`. The branch is number `at` in the ancestors.
fn kotlin_checked_this<'s>(ctx: &ExtractCtx<'s, '_>, at: usize) -> Option<&'s str> {
    let anc = &ctx.ancestors;
    let (node, inner) = (anc[at].0, anc.get(at + 1)?.0);
    let is_this = |node: Node| ctx.kind_of(node) == "this_expression" && ctx.text(node).trim() == "this";
    let check = node.named_child(0).filter(|check| check.id() != inner.id())?;
    let ty = if ctx.kind_of(node) == "when_entry" {
        let subject = anc[at.checked_sub(1)?].0.named_child(0).filter(|subject| ctx.kind_of(*subject) == "when_subject")?;
        let only = node.named_child(1).is_some_and(|next| ctx.kind_of(next) != "type_test");
        subject.named_child(0).filter(|subject| only && is_this(*subject))?;
        ctx.text(check).trim().strip_prefix("is ")?
    } else {
        // Not in the `else` branch.
        node.named_child(1).filter(|then| then.id() == inner.id())?;
        let on = check.named_child(0).filter(|on| ctx.kind_of(check) == "is_expression" && is_this(*on))?;
        ctx.text(check)[on.end_byte() - check.start_byte()..].trim().strip_prefix("is ")?
    };
    let name = ty.split('<').next()?.rsplit('.').next()?.trim();
    is_ident(name).then_some(name)
}

/// `r.param` for the lambda of `r.param("x") { .. }`, which is number `at` in the ancestors.
fn kotlin_lambda_callee<'t>(ctx: &ExtractCtx<'_, 't>, at: usize) -> Option<Node<'t>> {
    let anc = &ctx.ancestors;
    let around = |up: usize| at.checked_sub(up).map(|at| anc[at].0);
    around(1).filter(|node| ctx.kind_of(*node) == "annotated_lambda")?;
    // `call_expression > annotated_lambda`, or with a `call_suffix` between them.
    let call = around(2)?;
    let call = if ctx.kind_of(call) == "call_suffix" { around(3)? } else { call };
    let mut called = Some(call).filter(|call| ctx.kind_of(*call) == "call_expression")?.named_child(0)?;
    // `r.param("x") { }`: the arguments form an inner call.
    for _ in 0..3 {
        if ctx.kind_of(called) != "call_expression" {
            break;
        }
        called = called.named_child(0)?;
    }
    Some(called)
}

/// The receiver type `X` of a Kotlin function's last parameter when it is a function type with
/// a receiver (`build: Route.() -> Unit`, `block: suspend CoroutineScope.(T) -> Unit`).
pub(crate) fn kotlin_last_param_lambda_receiver(sig: &str) -> Option<&str> {
    let at = sig.find("fun ")?;
    let bytes = sig.as_bytes();
    let mut angle = 0i32;
    let mut open = None;
    for (i, &b) in bytes.iter().enumerate().skip(at + 4) {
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
    let mut last_start = open + 1;
    let mut prev_start = open + 1;
    let mut close = None;
    for (i, &b) in bytes.iter().enumerate().skip(open) {
        match b {
            b'(' | b'<' | b'[' | b'{' => depth += 1,
            b'>' if i > 0 && bytes[i - 1] == b'-' => {}
            b')' | b'>' | b']' | b'}' => {
                depth -= 1;
                if depth == 0 && b == b')' {
                    close = Some(i);
                    break;
                }
            }
            b',' if depth == 1 => {
                prev_start = last_start;
                last_start = i + 1;
            }
            _ => {}
        }
    }
    // The signature of `fun site(build: Site.() -> Unit = {}) { .. }` ends at the first brace.
    let close = close.or_else(|| sig.trim_end().ends_with('=').then_some(sig.len()))?;
    let mut last = sig[last_start..close].trim();
    // A trailing comma (`configure: T.() -> Unit,\n)`) leaves an empty last parameter.
    if last.is_empty() && last_start > open + 1 {
        last = sig[prev_start..last_start - 1].trim();
    }
    let ty = last.split_once(':')?.1.trim();
    let ty = ty.strip_prefix("suspend ").unwrap_or(ty).trim_start();
    let end = ty.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.' || c == '<' || c == '>' || c == '*' || c == ' ' || c == ','))?;
    if !ty[end..].starts_with('(') || !ty[..end].ends_with('.') {
        return None;
    }
    let recv = ty[..end - 1].trim();
    let recv = recv.split('<').next()?.trim();
    // A nested type stays qualified (`Parameters.Builder`): its last segment alone is shared by
    // many classes. A type parameter of the function (`<T> f(block: T.() -> Unit)`) names no
    // class.
    if recv.len() == 1 || matches!(recv, "Unit" | "Any") {
        return None;
    }
    let generics = sig[at + 4..].trim_start();
    if let Some(g) = generics.strip_prefix('<') {
        let g = &g[..g.find('>').unwrap_or(g.len())];
        if g.split(',').any(|p| p.trim().trim_start_lit("reified ").split(':').next().map(str::trim) == Some(recv)) {
            return None;
        }
    }
    let class_like = |seg: &str| !seg.is_empty() && seg.starts_with(|c: char| c.is_ascii_uppercase()) && is_ident(seg);
    recv.split('.').all(class_like).then_some(recv)
}

fn swift_is_exported(node: Node, ctx: &ExtractCtx) -> bool {
    let mut cur = node.walk();
    for ch in node.named_children(&mut cur) {
        if ctx.kind_of(ch) == "modifiers" {
            let txt = ctx.text(ch);
            if txt.contains("private") || txt.contains("fileprivate") {
                return false;
            }
            return true;
        }
    }
    true
}

fn extract_swift_supertypes(node: Node, ctx: &ExtractCtx) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = node.walk();
    for ch in node.named_children(&mut cur) {
        if ctx.kind_of(ch) == "inheritance_specifier" {
            let raw = ch
                .child_by_field_id(ctx.ids.f_inherits_from)
                .map(|n| ctx.text(n))
                .unwrap_or_else(|| ctx.text(ch));
            let clean = swift_type_name(raw);
            if !clean.is_empty() && !out.contains(&clean) {
                out.push(clean);
            }
        }
    }
    out
}

fn extract_swift_symbol<'a, 't>(
    node: Node<'t>,
    kind: &str,
    start_line: usize,
    end_line: usize,
    ctx: &ExtractCtx<'a, 't>,
) -> Option<(ParsedSymbol, bool, bool)> {
    let exported = swift_is_exported(node, ctx);
    match kind {
        "class_declaration" => {
            let dk = node
                .child_by_field_id(ctx.ids.f_declaration_kind)
                .map(|n| ctx.text(n).trim())
                .unwrap_or("class");
            // `extension Foo { ... }` is scope-only (handled in `walk_node`), never a duplicate symbol!
            if dk == "extension" {
                return None;
            }
            let name = node
                .child_by_field_id(ctx.ids.f_name)
                .map(|n| ctx.text(n).trim())?;
            let name = unquoted(name);
            let clean_name = clean_swift_type_name(name);
            let sym_name = if clean_name.is_empty() {
                name
            } else {
                clean_name.as_str()
            };
            if !is_ident(sym_name) {
                return None;
            }
            let sym_kind = match dk {
                "struct" => SymbolKind::Struct,
                "enum" => SymbolKind::Enum,
                _ => SymbolKind::Class,
            };
            let supers = extract_swift_supertypes(node, ctx);
            Some((
                make_sym(
                    sym_name, sym_kind, start_line, end_line, exported, supers, node, ctx,
                ),
                true,
                false,
            ))
        }
        "protocol_declaration" => {
            let name = node
                .child_by_field_id(ctx.ids.f_name)
                .and_then(|n| declared_name(ctx.text(n)))?;
            let supers = extract_swift_supertypes(node, ctx);
            Some((
                make_sym(
                    name,
                    SymbolKind::Interface,
                    start_line,
                    end_line,
                    exported,
                    supers,
                    node,
                    ctx,
                ),
                true,
                false,
            ))
        }
        "function_declaration" | "protocol_function_declaration" => {
            let name = node
                .child_by_field_id(ctx.ids.f_name)
                .map(|n| ctx.text(n).trim())?;
            // `==` in `static func == (..)` stays as it is.
            let name = declared_name(name).unwrap_or(name);
            if name.is_empty() {
                return None;
            }
            let sym_kind = if ctx.scope_stack.is_empty() {
                SymbolKind::Function
            } else {
                SymbolKind::Method
            };
            let has_body = node.child_by_field_id(ctx.ids.f_body).is_some();
            Some((
                make_sym(
                    name,
                    sym_kind,
                    start_line,
                    end_line,
                    exported,
                    Vec::new(),
                    node,
                    ctx,
                ),
                false,
                has_body,
            ))
        }
        "init_declaration" => {
            let has_body = node.child_by_field_id(ctx.ids.f_body).is_some();
            Some((
                make_sym(
                    "init",
                    SymbolKind::Method,
                    start_line,
                    end_line,
                    exported,
                    Vec::new(),
                    node,
                    ctx,
                ),
                false,
                has_body,
            ))
        }
        "deinit_declaration" => Some((
            make_sym(
                "deinit",
                SymbolKind::Method,
                start_line,
                end_line,
                false,
                Vec::new(),
                node,
                ctx,
            ),
            false,
            true,
        )),
        "subscript_declaration" => Some((
            make_sym(
                "subscript",
                SymbolKind::Property,
                start_line,
                end_line,
                exported,
                Vec::new(),
                node,
                ctx,
            ),
            false,
            false,
        )),
        "property_declaration" | "protocol_property_declaration" => {
            if !ctx.active_fn_stack.is_empty() {
                return None;
            }
            let pname = swift_prop_name(node, ctx)?.to_string();
            let sym_kind = if ctx.scope_stack.is_empty() {
                SymbolKind::Variable
            } else {
                SymbolKind::Property
            };
            Some((
                make_sym(
                    &pname,
                    sym_kind,
                    start_line,
                    end_line,
                    exported,
                    Vec::new(),
                    node,
                    ctx,
                ),
                false,
                false,
            ))
        }
        "enum_entry" => {
            let name = node
                .child_by_field_id(ctx.ids.f_name)
                .and_then(|n| declared_name(ctx.text(n)))?;
            Some((
                make_sym(
                    name,
                    SymbolKind::Field,
                    start_line,
                    end_line,
                    true,
                    Vec::new(),
                    node,
                    ctx,
                ),
                false,
                false,
            ))
        }
        "typealias_declaration" | "associatedtype_declaration" => {
            let name = node
                .child_by_field_id(ctx.ids.f_name)
                .map(|n| ctx.text(n).trim())
                .or_else(|| {
                    let mut cur = node.walk();
                    let found = node
                        .named_children(&mut cur)
                        .find(|ch| {
                            matches!(ctx.kind_of(*ch), "type_identifier" | "simple_identifier")
                        })
                        .map(|n| ctx.text(n).trim());
                    found
                })?;
            if !is_ident(name) {
                return None;
            }
            Some((
                make_sym(
                    name,
                    SymbolKind::TypeAlias,
                    start_line,
                    end_line,
                    exported,
                    Vec::new(),
                    node,
                    ctx,
                ),
                false,
                false,
            ))
        }
        _ => None,
    }
}

fn swift_prop_name<'a>(node: Node, ctx: &ExtractCtx<'a, '_>) -> Option<&'a str> {
    let name_node = node.child_by_field_id(ctx.ids.f_name)?;
    let raw_name = ctx.text(name_node).trim();
    // `pattern` can be `x` or `x: Type`
    let pname = raw_name
        .split(':')
        .next()
        .unwrap_or(raw_name)
        .trim()
        .trim_start_matches('`')
        .trim_end_matches('`');
    is_ident(pname).then_some(pname)
}

fn extract_swift_prop_name_and_type(node: Node, ctx: &ExtractCtx) -> Option<(String, String)> {
    let pname = swift_prop_name(node, ctx)?;
    let mut ty = String::new();
    let mut cur = node.walk();
    for ch in node.named_children(&mut cur) {
        if ctx.kind_of(ch) == "type_annotation" {
            let raw_ty = ctx.text(ch).trim().trim_start_matches(':').trim();
            ty = swift_type_name(raw_ty);
            if !ty.is_empty() {
                break;
            }
        }
    }
    if ty.is_empty() {
        let value = node.child_by_field_id(ctx.ids.f_value);
        ty = value.and_then(|value| swift_value_type(value, ctx)).unwrap_or_default();
    }
    Some((pname.to_string(), ty))
}

/// A Swift `func` / `init` parameter list in `swift_args::SwiftSig`'s stored form, read from the
/// whole declaration header (the stored signature is cut at 180 chars).
fn swift_param_list(node: Node, ctx: &ExtractCtx) -> Option<Box<str>> {
    let name = node.child_by_field_id(ctx.ids.f_name)?;
    let end = node
        .child_by_field_id(ctx.ids.f_body)
        .map_or(node.end_byte(), |b| b.start_byte());
    let src = ctx.source;
    let head = src.get(node.start_byte()..name.start_byte())?;
    let rest = src.get(name.end_byte()..end.max(name.end_byte()))?;
    crate::swift_args::parse_parts(head, rest).map(|sig| sig.to_stored())
}

/// Shape code of a Swift argument value (see `ParsedCall::labels`): `t` tuple literal, `c`
/// closure, `a` array literal, `e` a dictionary literal or an array whose elements are no tuples,
/// `s` string literal, `l` other literal, or none (a value of unknown type).
fn swift_arg_shape(value: Node, ctx: &ExtractCtx) -> Option<char> {
    match ctx.kind_of(value) {
        "tuple_expression" => (value.named_child_count() >= 2).then_some('t'),
        "lambda_literal" => Some('c'),
        "line_string_literal" | "multi_line_string_literal" | "raw_string_literal" => Some('s'),
        "integer_literal" | "real_literal" | "hex_literal" | "oct_literal" | "bin_literal"
        | "boolean_literal" => Some('l'),
        "dictionary_literal" => Some('e'),
        "array_literal" => {
            let first = value.named_child(0).map(|first| (ctx.kind_of(first), swift_arg_shape(first, ctx)));
            let no_tuples = first.is_some_and(|(kind, shape)| kind == "prefix_expression" || shape.is_some_and(|s| s != 't'));
            Some(if no_tuples { 'e' } else { 'a' })
        }
        _ => None,
    }
}

/// The argument shape of a Swift call or constructor (`ParsedCall::labels`), read from its
/// `call_suffix` / `constructor_suffix`. `None` for subscripts and calls without a suffix.
fn swift_call_labels<'t>(call: Node<'t>, ctx: &ExtractCtx<'_, 't>) -> Option<Box<str>> {
    let mut cur = call.walk();
    let suffix = call
        .named_children(&mut cur)
        .find(|n| matches!(ctx.kind_of(*n), "call_suffix" | "constructor_suffix"))?;
    let mut out = String::new();
    // `await f()` and `try await f()`: the async overload is the one called.
    let mut up = ctx.parent_of(call);
    for _ in 0..2 {
        match up.map(|p| ctx.kind_of(p)) {
            Some("await_expression") => {
                out.push('^');
                break;
            }
            Some("try_expression") => up = up.and_then(|p| ctx.parent_of(p)),
            _ => break,
        }
    }
    let mut first = true;
    let mut push_item = |out: &mut String, label: &str, shape: Option<char>| {
        if !first {
            out.push(',');
        }
        first = false;
        out.push_str(label);
        if let Some(c) = shape {
            out.push(':');
            out.push(c);
        }
    };
    let mut sc = suffix.walk();
    let mut pending_label: Option<&str> = None;
    if sc.goto_first_child() {
        loop {
            let n = sc.node();
            let field = sc.field_id();
            match ctx.kind_of(n) {
                "value_arguments" => {
                    if ctx.text(n).trim_start().starts_with('[') {
                        return None;
                    }
                    let mut ac = n.walk();
                    for arg in n.named_children(&mut ac) {
                        if ctx.kind_of(arg) != "value_argument" {
                            continue;
                        }
                        let label = arg
                            .child_by_field_id(ctx.ids.f_name)
                            .map(|l| ctx.text(l).trim().trim_matches('`'))
                            .filter(|l| !l.is_empty())
                            .unwrap_or("_");
                        let shape = arg
                            .child_by_field_id(ctx.ids.f_value)
                            .and_then(|v| swift_arg_shape(v, ctx));
                        push_item(&mut out, label, shape);
                    }
                }
                "simple_identifier" if field.is_some_and(|field| field.get() == ctx.ids.f_name) => {
                    pending_label = Some(ctx.text(n).trim());
                }
                "lambda_literal" => {
                    let label = pending_label.take().unwrap_or("{");
                    // A trailing closure with declared parameters (`{ path, cleanup in`) records
                    // their count, which picks among overloads taking closures of other arities.
                    let declared = n
                        .child_by_field_id(ctx.ids.f_type)
                        .and_then(|t| t.named_child(0))
                        .filter(|p| ctx.kind_of(*p) == "lambda_function_type_parameters")
                        .map(|p| {
                            let mut c = p.walk();
                            let k = p
                                .named_children(&mut c)
                                .filter(|x| ctx.kind_of(*x) == "lambda_parameter")
                                .count();
                            k
                        })
                        .filter(|&k| k <= 9);
                    let shape = declared.map_or('c', |k| char::from(b'0' + k as u8));
                    push_item(&mut out, label, Some(shape));
                }
                _ => {}
            }
            if !sc.goto_next_sibling() {
                break;
            }
        }
    }
    Some(out.into_boxed_str())
}

/// The type an implicit member call `.foo(...)` is looked up in, when the code names it: the
/// declared type of the property it initializes (`let x: T = .foo()`), or the enclosing
/// function's return type for `return .foo()`.
fn swift_implicit_member_type<'t>(call: Node<'t>, ctx: &ExtractCtx<'_, 't>) -> Option<String> {
    let mut p = ctx.parent_of(call)?;
    while matches!(ctx.kind_of(p), "try_expression" | "await_expression") {
        p = ctx.parent_of(p)?;
    }
    let raw = match ctx.kind_of(p) {
        "property_declaration" => {
            let mut cur = p.walk();
            let ann = p
                .named_children(&mut cur)
                .find(|ch| ctx.kind_of(*ch) == "type_annotation")?;
            ctx.text(ann).trim().trim_start_matches(':').trim()
        }
        "control_transfer_statement" if ctx.text(p).trim_start().starts_with("return") => {
            let mut a = ctx.parent_of(p);
            loop {
                let n = a?;
                match ctx.kind_of(n) {
                    "lambda_literal" => return None,
                    "function_declaration" => {
                        break ctx.text(n.child_by_field_id(ctx.ids.f_return_type)?).trim();
                    }
                    _ => a = ctx.parent_of(n),
                }
            }
        }
        _ => return None,
    };
    let raw = raw.trim_end_matches(['?', '!']).trim();
    if raw == "Self" {
        return ctx.scope_stack.last().cloned();
    }
    let ty = clean_swift_type_name(raw);
    (is_ident(&ty) && ty.starts_with(|c: char| c.is_ascii_uppercase())).then_some(ty)
}

/// The receiver for a call on `name` when the innermost closure around the call declares it:
/// `@clt:<Type>:<name>` for `{ (name: Type) in .. }`, `@cl:<callee>:<i>:<name>` for parameter
/// `i` of a trailing closure passed to `callee` (`PackageGraphTester(g) { result in .. }`), so
/// the resolver reads its type from the parameter `callee` declares. `None` when no closure in
/// the enclosing function declares `name`, or the one that does is not a trailing closure.
fn swift_closure_param_receiver(name: &str, ctx: &ExtractCtx<'_, '_>) -> Option<String> {
    if !is_ident(name) {
        return None;
    }
    for &(anc, ..) in ctx.ancestors.iter().rev() {
        match ctx.kind_of(anc) {
            "function_declaration" | "init_declaration" | "class_body" | "protocol_body"
            | "computed_property" | "source_file" => return None,
            "lambda_literal" => {}
            _ => continue,
        }
        let Some(params) = anc
            .child_by_field_id(ctx.ids.f_type)
            .and_then(|t| t.named_child(0))
            .filter(|p| ctx.kind_of(*p) == "lambda_function_type_parameters")
        else {
            continue;
        };
        let mut cur = params.walk();
        let Some((i, param)) = params
            .named_children(&mut cur)
            .filter(|p| ctx.kind_of(*p) == "lambda_parameter")
            .enumerate()
            .find(|(_, p)| {
                p.child_by_field_id(ctx.ids.f_name)
                    .is_some_and(|n| ctx.text(n).trim() == name)
            })
        else {
            continue;
        };
        if let Some(ty) = param.child_by_field_id(ctx.ids.f_type) {
            let ty = swift_type_name(ctx.text(ty)).replace("::", ".");
            return (ty.split('.').all(is_ident) && ty.starts_with(|c: char| c.is_ascii_uppercase()))
                .then(|| format!("@clt:{ty}:{name}"));
        }
        let call = ctx
            .parent_of(anc)
            .filter(|p| ctx.kind_of(*p) == "call_suffix")
            .and_then(|p| ctx.parent_of(p))
            .filter(|p| ctx.kind_of(*p) == "call_expression")?;
        let head = call.named_child(0)?;
        let callee_node = match ctx.kind_of(head) {
            "simple_identifier" => head,
            "navigation_expression" => {
                let suf = head.child_by_field_id(ctx.ids.f_suffix)?;
                suf.child_by_field_id(ctx.ids.f_suffix).unwrap_or(suf)
            }
            _ => return None,
        };
        let callee = ctx.text(callee_node).trim().trim_start_matches('.');
        return is_ident(callee).then(|| format!("@cl:{callee}:{i}:{name}"));
    }
    None
}

fn extract_swift_call<'a, 't>(node: Node<'t>, fallback_line: usize, ctx: &mut ExtractCtx<'a, 't>) {
    let Some(mut first) = node.named_child(0) else {
        return;
    };
    // tree-sitter-swift attaches the call suffix to a whole prefix or binary expression
    // (`!a.b()`, `x + f(y)`): the called expression is its operand / right-hand operand.
    for _ in 0..16 {
        let field = match ctx.kind_of(first) {
            "prefix_expression" if !ctx.text(first).trim_start().starts_with('.') => "target",
            "additive_expression"
            | "multiplicative_expression"
            | "comparison_expression"
            | "equality_expression"
            | "conjunction_expression"
            | "disjunction_expression"
            | "infix_expression" => "rhs",
            "nil_coalescing_expression" => "if_nil",
            "range_expression" => "end",
            _ => break,
        };
        match first.child_by_field_name(field) {
            Some(inner) => first = inner,
            None => return,
        }
    }
    // `values[0]` has the same kind of node, and calls no `values`. `Environment[.shell]` runs code of the type.
    let suffix = node.named_child(1).filter(|n| ctx.kind_of(*n) == "call_suffix");
    if suffix.and_then(|n| n.child(0)).is_some_and(|args| ctx.text(args).starts_with('[')) {
        let name = ctx.text(first).rsplit('.').next().unwrap_or_default().trim_start();
        if !name.starts_with(|c: char| c.is_ascii_uppercase()) {
            return;
        }
    }
    let labels = swift_call_labels(node, ctx);
    let fk = ctx.kind_of(first);
    if fk == "prefix_expression" {
        // Implicit member `.foo(...)` / `.init(...)`: a member of the contextual type.
        let raw = ctx.text(first).trim();
        let Some(member) = raw.strip_prefix('.').map(str::trim) else {
            return;
        };
        if !is_ident(member) {
            return;
        }
        let ty = swift_implicit_member_type(node, ctx);
        let (receiver, callee) = match (member, ty) {
            ("init", Some(ty)) => ("@new".to_string(), ty),
            // The resolver finds the type by the argument labels; `impact` counts the ones it
            // cannot as unresolved callers of the module's types.
            ("init", None) => ("@implicit".to_string(), member.to_string()),
            (_, Some(ty)) => (format!("@implicit:{ty}"), member.to_string()),
            (_, None) => ("@implicit".to_string(), member.to_string()),
        };
        ctx.calls.push(ParsedCall {
            caller_qualified_name: ctx.swift_caller(),
            receiver: Some(receiver),
            callee_name: callee,
            line: first.start_position().row + 1,
            arg_count: None,
            labels,
        });
        return;
    }
    if fk == "navigation_expression" {
        let target_n = first.child_by_field_id(ctx.ids.f_target);
        let suffix_n = first.child_by_field_id(ctx.ids.f_suffix);
        let callee_node = suffix_n
            .and_then(|s| s.child_by_field_id(ctx.ids.f_suffix).or(Some(s)))
            .unwrap_or(first);
        let callee = unquoted(ctx.text(callee_node).trim().trim_start_matches('.').trim());
        let call_line = callee_node.start_position().row + 1;
        let target_raw = target_n.map(|t| ctx.text(t).trim()).unwrap_or("");
        if callee == "init" {
            // `self.init(...)` / `Self.init(...)` delegate to an init of the enclosing type,
            // `super.init(...)` to the superclass init; `T.init(...)` constructs `T`.
            let (receiver, callee_name) = match target_raw {
                "self" | "Self" => match ctx.scope_stack.last() {
                    Some(cls) => ("@new".to_string(), cls.clone()),
                    None => return,
                },
                "super" => ("@super_ctor".to_string(), "@ctor".to_string()),
                t => {
                    let ty = clean_swift_type_name(t);
                    if !is_ident(&ty) || !ty.starts_with(|c: char| c.is_ascii_uppercase()) {
                        return;
                    }
                    ("@new".to_string(), ty)
                }
            };
            ctx.calls.push(ParsedCall {
                caller_qualified_name: ctx.swift_caller(),
                receiver: Some(receiver),
                callee_name,
                line: call_line,
                arg_count: None,
                labels,
            });
            return;
        }
        let recv = target_n.and_then(|t| {
            let raw = target_raw;
            if matches!(raw, "self" | "Self" | "super") {
                Some(raw.to_string())
            } else if let Some(lit) = swift_collection_literal_type(raw) {
                // `[a, b].f()`, `[k: v].f()` (a one-element `[T.self]` is not an `array_literal`).
                Some(lit.to_string())
            } else if ctx.kind_of(t) == "simple_identifier" {
                // A closure parameter (`{ result in result.checkTarget(..) }`) is typed by the
                // closure the called function takes.
                swift_closure_param_receiver(raw, ctx).or_else(|| {
                    let c = clean_java_csharp_receiver(raw);
                    (!c.is_empty()).then_some(c)
                })
            } else if let Some(literal) = literal_receiver(t, ctx) {
                Some(literal)
            } else if let Some(path) = swift_path(t, ctx) {
                Some(path)
            } else if raw.starts_with('.') || raw.ends_with(']') {
                // `.regex(x).run()`: `regex` is no variable. `list[0].run()` is not on the list.
                Some(LOST_RECEIVER.to_string())
            } else {
                let c = clean_java_csharp_receiver(raw);
                Some(if c.is_empty() { LOST_RECEIVER.to_string() } else { c })
            }
        });
        if is_ident(callee) {
            ctx.calls.push(ParsedCall {
                caller_qualified_name: ctx.swift_caller(),
                receiver: recv,
                callee_name: callee.to_string(),
                line: call_line,
                arg_count: None,
                labels,
            });
        }
        return;
    }
    let callee = unquoted(ctx.text(first).trim());
    if is_ident(callee) {
        let is_ctor = callee
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_uppercase());
        // `Self(...)` constructs the enclosing type.
        let callee = match (callee, ctx.scope_stack.last()) {
            ("Self", Some(cls)) => cls.clone(),
            ("Self", None) => return,
            _ => callee.to_string(),
        };
        ctx.calls.push(ParsedCall {
            caller_qualified_name: ctx.swift_caller(),
            receiver: is_ctor.then(|| "@new".to_string()),
            callee_name: callee,
            line: first.start_position().row + 1,
            arg_count: None,
            labels,
        });
    } else {
        let _ = fallback_line;
    }
}

fn extract_swift_attribute_call<'a, 't>(
    node: Node<'t>,
    fallback_line: usize,
    ctx: &mut ExtractCtx<'a, 't>,
) {
    let raw = ctx.text(node).trim();
    let after_at = raw.strip_prefix('@').unwrap_or(raw).trim();
    let head = after_at
        .split(['(', '<', ' ', '\n', '\r', '\t'])
        .next()
        .unwrap_or("")
        .trim();
    let leaf = head.rsplit('.').next().unwrap_or(head).trim();
    if !is_ident(leaf) || !leaf.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
        return;
    }
    // Skip Swift built-in compiler/concurrency/framework attributes so only repo property wrappers
    // (like `@Option`, `@Argument`, `@Flag`) emit constructor/type edges.
    if matches!(
        leaf,
        "MainActor"
            | "Sendable"
            | "GlobalActor"
            | "NSApplicationMain"
            | "UIApplicationMain"
            | "NSManaged"
            | "NSCopying"
            | "IBOutlet"
            | "IBAction"
            | "IBDesignable"
            | "IBInspectable"
            | "GKInspectable"
            | "ObjC"
            | "Published"
            | "ObservedObject"
            | "StateObject"
            | "EnvironmentObject"
            | "State"
            | "Binding"
            | "Environment"
            | "Observable"
            | "Bindable"
    ) {
        return;
    }
    ctx.calls.push(ParsedCall {
        caller_qualified_name: ctx.swift_caller(),
        receiver: Some("@new".to_string()),
        callee_name: leaf.to_string(),
        line: fallback_line,
        arg_count: None,
        labels: None,
    });
}

fn extract_js_require_specifier(node: Node, ctx: &ExtractCtx) -> Option<String> {
    if ctx.kind_of(node) != "call_expression" {
        return None;
    }
    let func = node.child_by_field_id(ctx.ids.f_function)?;
    if ctx.text(func).trim() != "require" {
        return None;
    }
    let args = node.child_by_field_id(ctx.ids.f_arguments)?;
    let arg = args.named_child(0)?;
    if !matches!(ctx.kind_of(arg), "string" | "template_string") {
        return None;
    }
    let raw = ctx
        .text(arg)
        .trim()
        .trim_matches(|c| c == '\'' || c == '"' || c == '`')
        .trim();
    (!raw.is_empty()).then(|| raw.to_string())
}

/// `./m` of `await import('./m')`.
fn js_awaited_import(node: Node, ctx: &ExtractCtx) -> Option<String> {
    let node = ts_unwrap_parens(node);
    if ctx.kind_of(node) != "await_expression" {
        return None;
    }
    let call = ts_unwrap_parens(node.named_child(0)?);
    if ctx.kind_of(call) != "call_expression" || ctx.kind_of(call.child_by_field_id(ctx.ids.f_function)?) != "import" {
        return None;
    }
    let from = call.child_by_field_id(ctx.ids.f_arguments)?.named_child(0)?;
    let is_text = ctx.kind_of(from) == "string" || ctx.kind_of(from) == "template_string" && !ctx.text(from).contains("${");
    let name = ctx.text(from).trim().trim_matches(|c| matches!(c, '\'' | '"' | '`')).trim();
    (is_text && !name.is_empty()).then(|| name.to_string())
}

/// `const { a, b: c } = await import('./m')`, `const m = await import('./m')` and
/// `const a = (await import('./m')).a`.
fn js_loaded_names(node: Node, ctx: &ExtractCtx) -> Option<Vec<ParsedImport>> {
    let name = node.child_by_field_id(ctx.ids.f_name)?;
    let value = ts_unwrap_parens(node.child_by_field_id(ctx.ids.f_value)?);
    let line = node.start_position().row + 1;
    let import = |from: &str, name: &str, alias: &str| {
        is_ident(alias).then(|| ParsedImport {
            raw_module: from.to_string(),
            imported_name: Some(name.to_string()),
            alias: Some(alias.to_string()),
            line,
        })
    };
    let is_name = ctx.kind_of(name) == "identifier";
    if ctx.kind_of(value) == "member_expression" {
        let from = js_awaited_import(value.child_by_field_id(ctx.ids.f_object)?, ctx)?;
        let member = ctx.text(value.child_by_field_id(ctx.ids.f_property)?).trim();
        return is_name.then(|| import(&from, member, ctx.text(name).trim()).into_iter().collect());
    }
    let from = js_awaited_import(value, ctx)?;
    if is_name {
        return Some(import(&from, "*", ctx.text(name).trim()).into_iter().collect());
    }
    if ctx.kind_of(name) != "object_pattern" {
        return Some(Vec::new());
    }
    let mut cur = name.walk();
    let names = name.named_children(&mut cur).filter_map(|part| {
        let of = |n: Node| match ctx.kind_of(n) {
            "assignment_pattern" | "object_assignment_pattern" => n.child_by_field_id(ctx.ids.f_left).map(|n| ctx.text(n).trim()),
            _ => Some(ctx.text(n).trim()),
        };
        let (key, alias) = match ctx.kind_of(part) {
            "pair_pattern" => {
                (ctx.text(part.child_by_field_id(ctx.ids.f_key)?).trim(), of(part.child_by_field_id(ctx.ids.f_value)?)?)
            }
            "shorthand_property_identifier_pattern" | "object_assignment_pattern" => (of(part)?, of(part)?),
            _ => return None,
        };
        is_ident(key).then(|| import(&from, key, alias)).flatten()
    });
    Some(names.collect())
}

/// Imports hold for the whole file. When a name stands for two things in it, only the module is kept.
fn add_loaded_imports(loaded: Vec<ParsedImport>, symbols: &[ParsedSymbol], imports: &mut Vec<ParsedImport>) {
    fn name(i: &ParsedImport) -> Option<&str> {
        i.alias.as_deref().or(i.imported_name.as_deref())
    }
    let same = |a: &ParsedImport, b: &ParsedImport| a.raw_module == b.raw_module && a.imported_name == b.imported_name;
    let mut out = Vec::new();
    for one in &loaded {
        let is_other = |i: &ParsedImport| name(i) == name(one) && !same(i, one);
        let is_clear = !loaded.iter().chain(imports.iter()).any(is_other)
            && !symbols.iter().any(|s| Some(s.qualified_name.as_str()) == name(one));
        let one = if is_clear { one.clone() } else { ParsedImport { imported_name: None, alias: None, ..one.clone() } };
        if !out.iter().chain(imports.iter()).any(|i| name(i) == name(&one) && same(i, &one)) {
            out.push(one);
        }
    }
    imports.extend(out);
}

fn is_js_require_expr(node: Node, ctx: &ExtractCtx) -> bool {
    let n = ts_unwrap_parens(node);
    if extract_js_require_specifier(n, ctx).is_some() {
        return true;
    }
    if ctx.kind_of(n) == "member_expression" {
        if let Some(obj) = n.child_by_field_id(ctx.ids.f_object) {
            return extract_js_require_specifier(ts_unwrap_parens(obj), ctx).is_some();
        }
    }
    false
}

/// Q5.1 (JS only): Model CommonJS `require('./m')` imports and `module.exports` / `exports.x` exports.
fn extract_js_cjs_import_export<'a, 't>(
    node: Node<'t>,
    kind: &str,
    ctx: &mut ExtractCtx<'a, 't>,
) {
    let line = node.start_position().row + 1;
    match kind {
        "variable_declarator" => {
            if let Some(loaded) = js_loaded_names(node, ctx) {
                ctx.loaded_imports.extend(loaded);
                return;
            }
            if ctx.language != Language::JavaScript {
                return;
            }
            let Some(name_node) = node.child_by_field_id(ctx.ids.f_name) else {
                return;
            };
            let Some(val_node) = node.child_by_field_id(ctx.ids.f_value) else {
                return;
            };
            let val = ts_unwrap_parens(val_node);
            // Case A: `const X = require('./m')` or `const { a, b: c } = require('./m')`
            if let Some(spec) = extract_js_require_specifier(val, ctx) {
                match ctx.kind_of(name_node) {
                    "identifier" => {
                        let alias = ctx.text(name_node).trim();
                        if is_ident(alias) {
                            ctx.imports.push(ParsedImport {
                                raw_module: spec,
                                imported_name: Some("default".to_string()),
                                alias: Some(alias.to_string()),
                                line,
                            });
                        }
                    }
                    "object_pattern" => {
                        let mut cur = name_node.walk();
                        let mut pushed = false;
                        for ch in name_node.named_children(&mut cur) {
                            match ctx.kind_of(ch) {
                                "shorthand_property_identifier_pattern" => {
                                    let k = ctx.text(ch).trim();
                                    if is_ident(k) {
                                        ctx.imports.push(ParsedImport {
                                            raw_module: spec.clone(),
                                            imported_name: Some(k.to_string()),
                                            alias: None,
                                            line,
                                        });
                                        pushed = true;
                                    }
                                }
                                "pair_pattern" => {
                                    let key = ch
                                        .child_by_field_id(ctx.ids.f_key)
                                        .map(|n| ctx.text(n).trim())
                                        .unwrap_or("");
                                    let val_n = ch.child_by_field_id(ctx.ids.f_value);
                                    let alias = val_n
                                        .and_then(|vn| {
                                            if ctx.kind_of(vn) == "assignment_pattern" {
                                                vn.child_by_field_id(ctx.ids.f_left)
                                            } else {
                                                Some(vn)
                                            }
                                        })
                                        .map(|n| ctx.text(n).trim())
                                        .unwrap_or("");
                                    if is_ident(key) && is_ident(alias) {
                                        ctx.imports.push(ParsedImport {
                                            raw_module: spec.clone(),
                                            imported_name: Some(key.to_string()),
                                            alias: Some(alias.to_string()),
                                            line,
                                        });
                                        pushed = true;
                                    }
                                }
                                "object_assignment_pattern" => {
                                    if let Some(left) = ch.child_by_field_id(ctx.ids.f_left) {
                                        let k = ctx.text(left).trim();
                                        if is_ident(k) {
                                            ctx.imports.push(ParsedImport {
                                                raw_module: spec.clone(),
                                                imported_name: Some(k.to_string()),
                                                alias: None,
                                                line,
                                            });
                                            pushed = true;
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                        if !pushed {
                            ctx.imports.push(ParsedImport {
                                raw_module: spec,
                                imported_name: None,
                                alias: None,
                                line,
                            });
                        }
                    }
                    _ => {}
                }
                return;
            }
            // Case B: `const foo = require('./m').bar`
            if ctx.kind_of(val) == "member_expression" {
                if let (Some(obj), Some(prop)) = (
                    val.child_by_field_id(ctx.ids.f_object),
                    val.child_by_field_id(ctx.ids.f_property),
                ) {
                    if let Some(spec) = extract_js_require_specifier(ts_unwrap_parens(obj), ctx) {
                        let prop_name = ctx.text(prop).trim();
                        if is_ident(prop_name) && ctx.kind_of(name_node) == "identifier" {
                            let alias = ctx.text(name_node).trim();
                            if is_ident(alias) {
                                ctx.imports.push(ParsedImport {
                                    raw_module: spec,
                                    imported_name: Some(prop_name.to_string()),
                                    alias: Some(alias.to_string()),
                                    line,
                                });
                            }
                        }
                    }
                }
            }
        }
        "call_expression" => {
            let Some(spec) = extract_js_require_specifier(node, ctx) else {
                return;
            };
            // Skip if already handled by enclosing `variable_declarator`
            if let Some(p) = ctx.parent_of(node) {
                let pk = ctx.kind_of(p);
                if pk == "variable_declarator" {
                    return;
                }
                if pk == "member_expression" {
                    if ctx
                        .parent_of(p)
                        .is_some_and(|gp| ctx.kind_of(gp) == "variable_declarator")
                    {
                        return;
                    }
                    if let Some(prop) = p.child_by_field_id(ctx.ids.f_property) {
                        let pname = ctx.text(prop).trim();
                        if is_ident(pname) {
                            ctx.imports.push(ParsedImport {
                                raw_module: spec,
                                imported_name: Some(pname.to_string()),
                                alias: None,
                                line,
                            });
                            return;
                        }
                    }
                }
            }
            ctx.imports.push(ParsedImport {
                raw_module: spec,
                imported_name: None,
                alias: None,
                line,
            });
        }
        "assignment_expression" => {
            if !ctx.active_fn_stack.is_empty() || !ctx.scope_stack.is_empty() {
                return;
            }
            let Some(lhs) = node.child_by_field_id(ctx.ids.f_left) else {
                return;
            };
            let Some(rhs) = node.child_by_field_id(ctx.ids.f_right) else {
                return;
            };
            let lhs_txt = ctx.text(lhs).trim();
            if lhs_txt == "module.exports" {
                let r = ts_unwrap_parens(rhs);
                match ctx.kind_of(r) {
                    "identifier" => {
                        let target = ctx.text(r).trim();
                        if is_ident(target) {
                            ctx.local_reexports.insert(target);
                            ctx.local_bindings.push((
                                "@default_export".to_string(),
                                "default".to_string(),
                                target.to_string(),
                            ));
                        }
                    }
                    "function_expression" => {
                        if let Some(fn_name) = r
                            .child_by_field_id(ctx.ids.f_name)
                            .map(|n| ctx.text(n).trim())
                            .filter(|s| is_ident(s))
                        {
                            ctx.local_bindings.push((
                                "@default_export".to_string(),
                                "default".to_string(),
                                fn_name.to_string(),
                            ));
                        }
                    }
                    "object" => {
                        let mut cur = r.walk();
                        for ch in r.named_children(&mut cur) {
                            match ctx.kind_of(ch) {
                                "shorthand_property_identifier" => {
                                    let k = ctx.text(ch).trim();
                                    if is_ident(k) {
                                        ctx.local_reexports.insert(k);
                                    }
                                }
                                "pair" => {
                                    let key = ch
                                        .child_by_field_id(ctx.ids.f_key)
                                        .map(|n| ctx.text(n).trim())
                                        .unwrap_or("");
                                    let val_n = ch.child_by_field_id(ctx.ids.f_value);
                                    if let Some(vn) = val_n {
                                        if ctx.kind_of(vn) == "identifier" {
                                            let target = ctx.text(vn).trim();
                                            if is_ident(key) && is_ident(target) {
                                                ctx.local_reexports.insert(target);
                                                if key != target {
                                                    ctx.local_bindings.push((
                                                        "@member:@cjs_exports".to_string(),
                                                        key.to_string(),
                                                        target.to_string(),
                                                    ));
                                                }
                                            }
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                }
            } else if let Some(exp_prop) = lhs_txt
                .strip_prefix("module.exports.")
                .or_else(|| lhs_txt.strip_prefix("exports."))
            {
                if is_ident(exp_prop) {
                    let r = ts_unwrap_parens(rhs);
                    if ctx.kind_of(r) == "identifier" {
                        let target = ctx.text(r).trim();
                        if is_ident(target) {
                            ctx.local_reexports.insert(target);
                            if exp_prop != target {
                                ctx.local_bindings.push((
                                    "@member:@cjs_exports".to_string(),
                                    exp_prop.to_string(),
                                    target.to_string(),
                                ));
                            }
                        }
                    }
                }
            }
        }
        _ => {}
    }
}

fn clean_php_type_name(raw: &str) -> String {
    let trimmed = raw.trim().trim_start_matches('?').trim();
    // Handle union/intersection types (`Logger|null`, `?Logger`, `A&B`): pick first non-primitive class type
    for part in trimmed.split(['|', '&']) {
        let p = part.trim().trim_start_matches('?').trim_start_matches('\\').trim();
        let leaf = p.rsplit('\\').next().unwrap_or(p).trim();
        if leaf.is_empty() || !is_ident(leaf) {
            continue;
        }
        if matches!(
            leaf.to_ascii_lowercase().as_str(),
            "null"
                | "void"
                | "bool"
                | "boolean"
                | "int"
                | "integer"
                | "float"
                | "double"
                | "string"
                | "array"
                | "object"
                | "mixed"
                | "callable"
                | "iterable"
                | "never"
                | "false"
                | "true"
                | "self"
                | "static"
                | "parent"
        ) {
            continue;
        }
        return leaf.to_string();
    }
    String::new()
}

fn extract_php_var_doc_type(doc: &str) -> Option<String> {
    let idx = doc.find("@var")?;
    let rest = doc[idx + 4..].trim_start();
    let tok = rest.split_whitespace().next()?;
    let clean = clean_php_type_name(tok.trim_end_lit("[]"));
    (!clean.is_empty()).then_some(clean)
}

fn clean_php_receiver(raw: &str) -> String {
    let trimmed = raw.trim();
    if matches!(trimmed, "$this" | "this") {
        return "this".to_string();
    }
    if matches!(trimmed, "parent" | "static" | "self") {
        return trimmed.to_string();
    }
    // Preserve `$this->prop` -> `prop` and `$obj->prop` / `$this->a->b` -> `a.b`
    let norm = trimmed.replace("?->", "->");
    if !norm.contains('(') && !norm.contains('[') && !norm.contains(' ') {
        if norm.contains("->") {
            let parts: Vec<&str> = norm
                .split("->")
                .map(|p| p.trim().trim_start_matches('$'))
                .filter(|p| !p.is_empty())
                .collect();
            let start = if parts.first() == Some(&"this") { 1 } else { 0 };
            let tail = &parts[start..];
            if !tail.is_empty() && tail.iter().all(|s| is_ident(s)) {
                return tail.join(".");
            }
        }
        let no_sigil = norm.trim_start_matches('$').trim_start_matches('\\');
        let leaf = no_sigil.rsplit('\\').next().unwrap_or(no_sigil).trim();
        if is_ident(leaf) {
            return leaf.to_string();
        }
    }
    clean_receiver(trimmed.trim_start_matches('$'))
}

fn extract_php_new_type(node: Node, ctx: &ExtractCtx) -> Option<String> {
    let mut cur = node.walk();
    for ch in node.named_children(&mut cur) {
        let ck = ctx.kind_of(ch);
        if matches!(ck, "name" | "qualified_name" | "relative_name") {
            let txt = ctx.text(ch).trim();
            if matches!(txt, "self" | "static") {
                return ctx.scope_stack.last().cloned();
            }
            if txt == "parent" {
                return Some("@super_ctor".to_string());
            }
            let clean = clean_php_type_name(txt);
            if !clean.is_empty() {
                return Some(clean);
            }
        }
    }
    None
}

fn extract_php_supertypes(node: Node, ctx: &ExtractCtx) -> Vec<String> {
    let mut out = Vec::new();
    let mut push_ty = |raw: &str| {
        let clean = clean_php_type_name(raw);
        if !clean.is_empty() && !out.contains(&clean) {
            out.push(clean);
        }
    };
    let mut cur = node.walk();
    for ch in node.named_children(&mut cur) {
        let ck = ctx.kind_of(ch);
        if matches!(ck, "base_clause" | "class_interface_clause") {
            let mut ccur = ch.walk();
            for tch in ch.named_children(&mut ccur) {
                push_ty(ctx.text(tch));
            }
        }
    }
    if let Some(body) = node.child_by_field_id(ctx.ids.f_body) {
        let mut bcur = body.walk();
        for bch in body.named_children(&mut bcur) {
            if ctx.kind_of(bch) == "use_declaration" {
                let mut ucur = bch.walk();
                for uch in bch.named_children(&mut ucur) {
                    if matches!(ctx.kind_of(uch), "name" | "qualified_name" | "relative_name") {
                        push_ty(ctx.text(uch));
                    }
                }
            }
        }
    }
    out
}

fn clean_ruby_const_name(raw: &str) -> String {
    let t = raw.trim().trim_start_lit("::").trim();
    let leaf = t.rsplit_cc().next().unwrap_or(t).trim();
    if is_ident(leaf) {
        leaf.to_string()
    } else {
        String::new()
    }
}

fn clean_ruby_receiver(raw: &str) -> String {
    let t = raw.trim();
    if matches!(t, "self" | "super") {
        return t.to_string();
    }
    if !t.contains('(') && !t.contains('[') && !t.contains(' ') && t.contains("::") {
        let leaf = clean_ruby_const_name(t);
        if !leaf.is_empty() {
            return leaf;
        }
    }
    clean_receiver(t)
}

fn extract_ruby_new_type(node: Node, ctx: &ExtractCtx) -> Option<String> {
    if ctx.kind_of(node) != "call" {
        return None;
    }
    let m = node.child_by_field_id(ctx.ids.f_method).map(|n| ctx.text(n).trim())?;
    if m != "new" {
        return None;
    }
    let recv = node.child_by_field_id(ctx.ids.f_receiver)?;
    let ty = clean_ruby_const_name(ctx.text(recv));
    if !ty.is_empty()
        && ty
            .chars()
            .next()
            .map(|c| c.is_ascii_uppercase())
            .unwrap_or(false)
    {
        Some(ty)
    } else {
        None
    }
}

fn extract_ruby_supertypes(node: Node, ctx: &ExtractCtx) -> Vec<String> {
    let mut out = Vec::new();
    let mut push_ty = |raw: &str| {
        let path = raw.trim().trim_start_lit("::");
        let clean = if path.split("::").all(is_ident) { path.to_string() } else { clean_ruby_const_name(raw) };
        if !clean.is_empty() && !out.contains(&clean) {
            out.push(clean);
        }
    };
    if let Some(sc) = node.child_by_field_id(ctx.ids.f_superclass) {
        let s = ctx.text(sc).trim().trim_start_matches('<').trim();
        push_ty(s);
    }
    // Scan direct children of class/module body for `include M`, `extend M`, `prepend M`
    let mut cur = node.walk();
    for ch in node.named_children(&mut cur) {
        let ck = ctx.kind_of(ch);
        if ck == "body_statement" {
            let mut bcur = ch.walk();
            for bch in ch.named_children(&mut bcur) {
                if ctx.kind_of(bch) == "call" && bch.child_by_field_id(ctx.ids.f_receiver).is_none()
                {
                    let mn = bch
                        .child_by_field_id(ctx.ids.f_method)
                        .map(|n| ctx.text(n).trim())
                        .unwrap_or("");
                    if matches!(mn, "include" | "extend" | "prepend") {
                        if let Some(args) = bch.child_by_field_id(ctx.ids.f_arguments) {
                            let mut acur = args.walk();
                            for ach in args.named_children(&mut acur) {
                                if matches!(ctx.kind_of(ach), "constant" | "scope_resolution") {
                                    push_ty(ctx.text(ach));
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

fn bind_ruby_params(node: Node, ctx: &mut ExtractCtx) {
    let mut cur = node.walk();
    for ch in node.named_children(&mut cur) {
        match ctx.kind_of(ch) {
            "identifier" => {
                let v = ctx.text(ch).trim();
                if is_ident(v) {
                    ctx.bind_local(v, "@local".to_string());
                }
            }
            "optional_parameter"
            | "keyword_parameter"
            | "splat_parameter"
            | "hash_splat_parameter"
            | "block_parameter" => {
                if let Some(nn) = ch
                    .child_by_field_id(ctx.ids.f_name)
                    .or_else(|| ch.named_child(0))
                {
                    let v = ctx.text(nn).trim().trim_start_matches(['*', '&']);
                    if is_ident(v) {
                        ctx.bind_local(v, "@local".to_string());
                    }
                }
            }
            "destructured_parameter" => bind_ruby_params(ch, ctx),
            _ => {}
        }
    }
}

fn is_ruby_keyword(s: &str) -> bool {
    matches!(
        s,
        "self"
            | "super"
            | "nil"
            | "true"
            | "false"
            | "return"
            | "yield"
            | "next"
            | "break"
            | "redo"
            | "retry"
            | "begin"
            | "end"
            | "if"
            | "unless"
            | "else"
            | "elsif"
            | "case"
            | "when"
            | "while"
            | "until"
            | "for"
            | "in"
            | "do"
            | "then"
            | "and"
            | "or"
            | "not"
            | "def"
            | "class"
            | "module"
            | "rescue"
            | "ensure"
            | "defined?"
            | "raise"
            | "fail"
            | "puts"
            | "print"
            | "p"
            | "pp"
            | "warn"
            | "require"
            | "require_relative"
            | "__FILE__"
            | "__LINE__"
            | "__dir__"
            | "__method__"
            | "__callee__"
    )
}

/// PHP `\A\f()`, `A\f()`, `namespace\f()`: the namespace (`A/B`, empty for the global one) and the
/// name of the function.
fn php_function_name(raw: &str, ctx: &ExtractCtx) -> (String, String) {
    let path = raw.replace('\\', "/");
    let (space, name) = path.rsplit_once('/').unwrap_or(("", &path));
    let name = name.trim().to_string();
    if let Some(space) = path.starts_with('/').then(|| space.trim_start_matches('/')) {
        return (space.to_string(), name);
    }
    let own = ctx.imports.iter().rev().find_map(|i| i.raw_module.strip_prefix("__php_ns__:")).unwrap_or("");
    let under = |rest: &str| if own.is_empty() || rest.is_empty() { format!("{own}{rest}") } else { format!("{own}/{rest}") };
    if let Some(rest) = space.strip_prefix("namespace") {
        return (under(rest.trim_start_matches('/')), name);
    }
    let (first, rest) = space.split_once('/').map_or((space, ""), |(first, rest)| (first, rest));
    let imported = ctx.imports.iter().find(|i| {
        !i.raw_module.starts_with("function ") && !i.raw_module.starts_with("const ") && !i.raw_module.starts_with("__php_ns__:")
            && i.alias.as_deref().or(i.imported_name.as_deref()) == Some(first)
    });
    match imported {
        Some(i) if rest.is_empty() => (i.raw_module.clone(), name),
        Some(i) => (format!("{}/{rest}", i.raw_module), name),
        None => (under(space), name),
    }
}

/// The locals of a block's parameters or of the left side of an assignment outside every method.
fn note_ruby_locals<'t>(node: Node<'t>, ctx: &mut ExtractCtx<'_, 't>) {
    match ctx.kind_of(node) {
        "identifier" => ctx.note_ruby_local(node),
        // `item.name = 1`, `list[i] = 1`: no local.
        "call" | "element_reference" => {}
        _ => {
            let mut cur = node.walk();
            for child in node.named_children(&mut cur).collect::<Vec<_>>() {
                note_ruby_locals(child, ctx);
            }
        }
    }
}

fn push_ruby_loose(name: &str, line: usize, ctx: &mut ExtractCtx) {
    ctx.ruby_loose.push(ParsedCall {
        caller_qualified_name: ctx.current_caller(),
        receiver: None,
        callee_name: name.to_string(),
        line,
        arg_count: None,
        labels: None,
    });
}

/// A name outside every method that is a word of Ruby or of rspec, not a method of the repo.
fn is_ruby_word_outside(name: &str) -> bool {
    matches!(
        name,
        "private" | "public" | "protected" | "module_function" | "private_class_method" | "block_given?" | "binding"
            | "raise" | "loop" | "__method__" | "described_class" | "it" | "puts" | "p" | "_1" | "_2" | "subject"
    )
}

fn is_rspec_dsl(s: &str) -> bool {
    matches!(
        s,
        "describe"
            | "RSpec"
            | "context"
            | "it"
            | "specify"
            | "example"
            | "let"
            | "let!"
            | "subject"
            | "subject!"
            | "before"
            | "after"
            | "around"
            | "shared_examples"
            | "shared_examples_for"
            | "shared_context"
            | "it_behaves_like"
            | "include_examples"
            | "include_context"
            | "expect"
            | "allow"
            | "double"
            | "instance_double"
            | "class_double"
            | "object_double"
            | "spy"
            | "receive"
            | "eq"
            | "eql"
            | "be"
            | "be_truthy"
            | "be_falsey"
            | "be_nil"
            | "be_a"
            | "be_an"
            | "be_empty"
            | "be_present"
            | "raise_error"
            | "change"
            | "match"
            | "match_array"
            | "contain_exactly"
            | "have_received"
            | "pending"
            | "skip"
            | "xit"
            | "xcontext"
            | "xdescribe"
            | "fit"
            | "fcontext"
            | "fdescribe"
            | "feature"
            | "scenario"
            | "given"
            | "background"
            | "assert"
            | "assert_equal"
            | "assert_nil"
            | "assert_raises"
            | "refute"
    )
}

fn extract_ruby_symbol_arg_name(raw: &str) -> Option<String> {
    let t = raw.trim();
    let stripped = if let Some(s) = t.strip_prefix(':') {
        s.trim_matches(|c| c == '"' || c == '\'')
    } else if (t.starts_with('\'') && t.ends_with('\'')) || (t.starts_with('"') && t.ends_with('"')) {
        &t[1..t.len().saturating_sub(1)]
    } else {
        return None;
    };
    let clean = stripped.trim();
    if !clean.is_empty() && !clean.starts_with('@') {
        Some(clean.to_string())
    } else {
        None
    }
}

fn push_ruby_alias(new: &str, old: &str, ctx: &mut ExtractCtx) {
    let ok = |s: &str| {
        let s = s.trim_end_matches(['?', '!', '=']);
        !s.is_empty() && is_ident(s)
    };
    if let Some(owner) = ctx.scope_stack.last() {
        if ok(new) && ok(old) && new != old {
            ctx.field_types.push((owner.clone(), format!("@alias:{new}"), old.to_string()));
        }
    }
}

/// The old name of a method that the class around has given a new one.
fn ruby_alias_of<'c>(new: &str, ctx: &'c ExtractCtx) -> Option<&'c str> {
    let owner = ctx.scope_stack.last()?;
    let of = |field: &str| field.strip_prefix("@alias:") == Some(new);
    ctx.field_types.iter().find(|(on, field, _)| on == owner && of(field)).map(|(_, _, old)| old.as_str())
}

/// A call from the `def self.new` of a class to what it stands in front of.
fn push_ruby_super_new(line: usize, ctx: &mut ExtractCtx) {
    ctx.calls.push(ParsedCall {
        caller_qualified_name: ctx.current_caller(),
        receiver: Some("@super_ctor".to_string()),
        callee_name: "new".to_string(),
        line,
        arg_count: None,
        labels: None,
    });
}

fn emit_extra_php_ruby_symbols<'a, 't>(
    node: Node<'t>,
    kind: &str,
    ctx: &mut ExtractCtx<'a, 't>,
) {
    let start_line = node.start_position().row + 1;
    let end_line = node.end_position().row + 1;
    match (ctx.language, kind) {
        (Language::Php, "property_declaration") => {
            let txt = ctx.text(node).trim_start();
            let exported = !txt.starts_with("private") && !txt.starts_with("protected");
            let mut cur = node.walk();
            for ch in node.named_children(&mut cur) {
                if ctx.kind_of(ch) == "property_element" {
                    if let Some(nn) = ch.child_by_field_id(ctx.ids.f_name) {
                        let name = ctx.text(nn).trim().trim_start_matches('$');
                        if is_ident(name) {
                            ctx.symbols.push(make_sym(
                                name,
                                SymbolKind::Field,
                                start_line,
                                end_line,
                                exported,
                                Vec::new(),
                                node,
                                ctx,
                            ));
                        }
                    }
                }
            }
        }
        (Language::Php, "const_declaration") => {
            let txt = ctx.text(node).trim_start();
            let exported = !txt.starts_with("private") && !txt.starts_with("protected");
            let mut cur = node.walk();
            for ch in node.named_children(&mut cur) {
                if ctx.kind_of(ch) == "const_element" {
                    if let Some(nn) = ch.named_child(0) {
                        let name = ctx.text(nn).trim();
                        if is_ident(name) {
                            ctx.symbols.push(make_sym(
                                name,
                                SymbolKind::Field,
                                start_line,
                                end_line,
                                exported,
                                Vec::new(),
                                node,
                                ctx,
                            ));
                        }
                    }
                }
            }
        }
        // `alias captured_by_block? captured_by_block`: a call of the new name in the class
        // calls the old method or attribute (pseudo-field `@alias:<new>` of the class).
        (Language::Ruby, "alias") => {
            if !ctx.active_fn_stack.is_empty() {
                return;
            }
            let (Some(new), Some(old)) =
                (node.child_by_field_id(ctx.ids.f_name), node.child_by_field_id(ctx.ids.f_alias))
            else {
                return;
            };
            let (new, old) = (ctx.text(new).trim(), ctx.text(old).trim());
            push_ruby_alias(new, old, ctx);
        }
        (Language::Ruby, "call") => {
            if !ctx.active_fn_stack.is_empty() || ctx.scope_stack.is_empty() {
                return;
            }
            if node.child_by_field_id(ctx.ids.f_receiver).is_some() {
                return;
            }
            let mn = node
                .child_by_field_id(ctx.ids.f_method)
                .map(|n| ctx.text(n).trim())
                .unwrap_or("");
            let Some(args) = node.child_by_field_id(ctx.ids.f_arguments) else {
                return;
            };
            match mn {
                "attr_reader" | "attr_writer" | "attr_accessor" => {
                    let mut cur = args.walk();
                    for ch in args.named_children(&mut cur) {
                        if let Some(aname) = extract_ruby_symbol_arg_name(ctx.text(ch)) {
                            if matches!(mn, "attr_reader" | "attr_accessor") {
                                ctx.symbols.push(make_sym(
                                    &aname,
                                    SymbolKind::Property,
                                    start_line,
                                    end_line,
                                    true,
                                    Vec::new(),
                                    node,
                                    ctx,
                                ));
                            }
                            if matches!(mn, "attr_writer" | "attr_accessor") {
                                let wname = format!("{}=", aname);
                                ctx.symbols.push(make_sym(
                                    &wname,
                                    SymbolKind::Property,
                                    start_line,
                                    end_line,
                                    true,
                                    Vec::new(),
                                    node,
                                    ctx,
                                ));
                            }
                        }
                    }
                }
                "alias_method" => {
                    let mut cur = args.walk();
                    let names: Vec<String> = args
                        .named_children(&mut cur)
                        .filter_map(|ch| extract_ruby_symbol_arg_name(ctx.text(ch)))
                        .collect();
                    if let [new, old] = names.as_slice() {
                        push_ruby_alias(new, old, ctx);
                    }
                }
                "def_delegator" => {
                    // `def_delegator :@target, :orig_method, :alias_name`
                    let mut cur = args.walk();
                    let arg_nodes: Vec<Node> = args.named_children(&mut cur).collect();
                    let target_node = arg_nodes.get(2).or_else(|| arg_nodes.get(1));
                    if let Some(tn) = target_node {
                        if let Some(dname) = extract_ruby_symbol_arg_name(ctx.text(*tn)) {
                            ctx.symbols.push(make_sym(
                                &dname,
                                SymbolKind::Property,
                                start_line,
                                end_line,
                                true,
                                Vec::new(),
                                node,
                                ctx,
                            ));
                        }
                    }
                }
                "def_delegators" => {
                    // `def_delegators :@target, :m1, :m2`
                    let mut cur = args.walk();
                    for ch in args.named_children(&mut cur).skip(1) {
                        if let Some(dname) = extract_ruby_symbol_arg_name(ctx.text(ch)) {
                            ctx.symbols.push(make_sym(
                                &dname,
                                SymbolKind::Property,
                                start_line,
                                end_line,
                                true,
                                Vec::new(),
                                node,
                                ctx,
                            ));
                        }
                    }
                }
                _ => {}
            }
        }
        (Language::Ruby, "assignment") => {
            if !ctx.active_fn_stack.is_empty() {
                return;
            }
            let Some(lhs) = node.child_by_field_id(ctx.ids.f_left) else {
                return;
            };
            if ctx.kind_of(lhs) != "constant" {
                return;
            }
            let cname = ctx.text(lhs).trim();
            if !is_ident(cname) {
                return;
            }
            let rhs = node.child_by_field_id(ctx.ids.f_right);
            // `Point = Struct.new(:x, :y)` or `Point = Data.define(:x, :y)` -> Class + Property members
            if let Some(r) = rhs {
                if ctx.kind_of(r) == "call" {
                    let rrecv = r
                        .child_by_field_id(ctx.ids.f_receiver)
                        .map(|n| ctx.text(n).trim())
                        .unwrap_or("");
                    let rmeth = r
                        .child_by_field_id(ctx.ids.f_method)
                        .map(|n| ctx.text(n).trim())
                        .unwrap_or("");
                    if (rrecv == "Struct" && rmeth == "new")
                        || (rrecv == "Data" && rmeth == "define")
                    {
                        ctx.symbols.push(make_sym(
                            cname,
                            SymbolKind::Class,
                            start_line,
                            end_line,
                            true,
                            Vec::new(),
                            node,
                            ctx,
                        ));
                        if let Some(args) = r.child_by_field_id(ctx.ids.f_arguments) {
                            ctx.scope_stack.push(cname.to_string());
                            let mut cur = args.walk();
                            for ch in args.named_children(&mut cur) {
                                if let Some(fname) = extract_ruby_symbol_arg_name(ctx.text(ch)) {
                                    // A member spans the whole `X = Struct.new(..) do .. end`
                                    // statement, as the reference indexes record it.
                                    ctx.symbols.push(make_sym(
                                        &fname,
                                        SymbolKind::Property,
                                        start_line,
                                        end_line,
                                        true,
                                        Vec::new(),
                                        node,
                                        ctx,
                                    ));
                                }
                            }
                            ctx.scope_stack.pop();
                        }
                        return;
                    }
                }
            }
            ctx.symbols.push(make_sym(
                cname,
                SymbolKind::Field,
                start_line,
                end_line,
                true,
                Vec::new(),
                node,
                ctx,
            ));
        }
        _ => {}
    }
}

/// The field of a Ruby class that makes its objects with its own `def self.new`, which starts on that line.
pub(crate) const RUBY_OWN_NEW: &str = "@new";

/// Ruby: `def self.of`, or `def of` in `class << self`.
fn ruby_is_of_class<'t>(method: Node<'t>, ctx: &ExtractCtx<'_, 't>) -> bool {
    if ctx.kind_of(method) == "singleton_method" {
        return true;
    }
    let mut around = std::iter::successors(ctx.parent_of(method), |node| ctx.parent_of(*node));
    around.find(|node| matches!(ctx.kind_of(*node), "singleton_class" | "class" | "module")).is_some_and(|node| ctx.kind_of(node) == "singleton_class")
}

/// Whether the code is in the `def self.new` of a class. There `super`, or a `new!` after `alias new! new`, makes the object.
fn in_ruby_own_new(ctx: &ExtractCtx) -> bool {
    let made = ctx.active_fn_stack.last().and_then(|caller| caller.rsplit_once_cc()).filter(|(_, name)| *name == "new");
    made.is_some_and(|(owner, _)| ctx.field_types.iter().any(|(of, field, _)| of == owner && field == RUBY_OWN_NEW))
}

/// `def io.path`, or a method in the block of `Class.new do .. end` or `Text.class_eval do .. end`:
/// a member of something without a name.
fn ruby_in_unnamed_class<'a, 't>(node: Node<'t>, ctx: &ExtractCtx<'a, 't>) -> bool {
    let object = (ctx.kind_of(node) == "singleton_method").then(|| node.child_by_field_name("object")).flatten();
    if object.is_some_and(|object| ctx.text(object).trim() != "self") {
        return true;
    }
    let mut below = node;
    while let Some(outer) = ctx.parent_of(below) {
        if matches!(ctx.kind_of(outer), "do_block" | "block") {
            let Some(call) = ctx.parent_of(outer).filter(|c| ctx.kind_of(*c) == "call") else { return false };
            let on = call.child_by_field_id(ctx.ids.f_receiver).map_or("", |n| ctx.text(n).trim());
            let name = call.child_by_field_id(ctx.ids.f_method).map_or("", |n| ctx.text(n).trim());
            return matches!((on, name), ("Class" | "Module" | "Struct", "new") | ("Data", "define"))
                || matches!(name, "class_eval" | "class_exec" | "module_eval" | "module_exec" | "instance_eval" | "instance_exec");
        }
        below = outer;
    }
    false
}

/// The constant `X` of `X = Struct.new(..) do .. end` (or `Data.define`) when the call has a block.
fn ruby_struct_with_body<'a, 't>(node: Node<'t>, ctx: &ExtractCtx<'a, 't>) -> Option<&'a str> {
    let lhs = node.child_by_field_id(ctx.ids.f_left)?;
    if ctx.kind_of(lhs) != "constant" {
        return None;
    }
    let r = node.child_by_field_id(ctx.ids.f_right)?;
    if ctx.kind_of(r) != "call" {
        return None;
    }
    let rrecv = r.child_by_field_id(ctx.ids.f_receiver).map(|n| ctx.text(n).trim())?;
    let rmeth = r.child_by_field_id(ctx.ids.f_method).map(|n| ctx.text(n).trim())?;
    if !((rrecv == "Struct" && rmeth == "new") || (rrecv == "Data" && rmeth == "define")) {
        return None;
    }
    let mut cur = r.walk();
    let has_block = r.named_children(&mut cur).any(|c| matches!(ctx.kind_of(c), "do_block" | "block"));
    let cname = ctx.text(lhs).trim();
    (has_block && is_ident(cname)).then_some(cname)
}

fn clean_java_csharp_type_name(raw: &str) -> String {
    let stripped = strip_cpp_template_args(raw);
    let mut s = stripped.trim();
    // Skip leading Java annotations `@Nullable Foo`
    while s.starts_with('@') {
        if let Some(ws) = s.find(char::is_whitespace) {
            s = s[ws..].trim_start();
        } else {
            return String::new();
        }
    }
    loop {
        let prev = s;
        for kw in [
            "final ",
            "ref ",
            "out ",
            "in ",
            "params ",
            "readonly ",
            "scoped ",
            "volatile ",
        ] {
            if let Some(r) = s.strip_prefix(kw) {
                s = r.trim_start();
            }
        }
        if s == prev {
            break;
        }
    }
    let trimmed = s
        .trim_end_matches(|c: char| matches!(c, '?' | '[' | ']' | '*' | ' ' | '.'))
        .trim();
    let tail = trimmed.rsplit('.').next().unwrap_or(trimmed).trim();
    if tail.is_empty()
        || !is_ident(tail)
        || is_csharp_type_keyword(tail)
        || matches!(tail, "void" | "var" | "boolean" | "dynamic")
    {
        String::new()
    } else {
        tail.to_string()
    }
}

/// `string` in `string.Join(..)`: the keywords of C# that name a type of its library.
pub(crate) fn is_csharp_type_keyword(name: &str) -> bool {
    matches!(
        name,
        "string"
            | "object"
            | "bool"
            | "char"
            | "byte"
            | "sbyte"
            | "short"
            | "ushort"
            | "int"
            | "uint"
            | "long"
            | "ulong"
            | "nint"
            | "nuint"
            | "float"
            | "double"
            | "decimal"
    )
}

/// The class a nested Java type is written with: `ImmutableList` in `ImmutableList.Builder<E>`. The
/// last part of a package has a small letter.
fn java_outer_class(raw: &str) -> Option<String> {
    let plain = strip_cpp_template_args(raw);
    let outer = plain.rsplit('.').nth(1)?.split_whitespace().next_back()?;
    (is_ident(outer) && outer.starts_with(|c: char| c.is_ascii_uppercase())).then(|| outer.to_string())
}

/// The base of the anonymous class around `node`, which is what `super` means there: its methods
/// have the class outside it as their owner. Empty when the code does not show one base; `None`
/// when the class around `node` has a name.
fn anonymous_class_base(node: Node, ctx: &ExtractCtx) -> Option<String> {
    let only = |mut bases: Vec<String>| if bases.len() == 1 { bases.remove(0) } else { String::new() };
    let mut inner = node;
    while let Some(outer) = inner.parent() {
        match (ctx.language, ctx.kind_of(outer)) {
            (Language::Java, "object_creation_expression") if ctx.kind_of(inner) == "class_body" => {
                return Some(outer.child_by_field_id(ctx.ids.f_type).map_or(String::new(), |t| java_type_name(ctx.text(t))));
            }
            (Language::Kotlin, "object_literal") => return Some(only(extract_kotlin_supertypes(outer, ctx))),
            (Language::Php, "anonymous_class" | "object_creation_expression")
                if ctx.kind_of(inner) == "declaration_list" =>
            {
                let mut cur = outer.walk();
                let base = outer.named_children(&mut cur).find(|c| ctx.kind_of(*c) == "base_clause");
                return Some(base.and_then(|b| b.named_child(0)).map_or(String::new(), |b| clean_php_type_name(ctx.text(b))));
            }
            (Language::TypeScript | Language::Tsx | Language::JavaScript, "class") => {
                // `const Row = class extends Base {..}` has a name.
                let named = outer.child_by_field_id(ctx.ids.f_name).is_some()
                    || outer.parent().is_some_and(|p| matches!(ctx.kind_of(p), "variable_declarator" | "assignment_expression"));
                return (!named).then(|| js_parent_class(node, ctx).unwrap_or_default());
            }
            (
                _,
                "class_declaration" | "abstract_class_declaration" | "interface_declaration" | "enum_declaration"
                | "record_declaration" | "enum_entry" | "enum_constant" | "object_declaration" | "companion_object"
                | "trait_declaration",
            ) => return None,
            _ => {}
        }
        inner = outer;
    }
    None
}

/// A declared Java type, with the class it is nested in: `ImmutableList::Builder`, `Path`.
fn java_type_name(raw: &str) -> String {
    let name = clean_java_csharp_type_name(raw);
    match java_outer_class(raw) {
        Some(outer) if !name.is_empty() => format!("{outer}::{name}"),
        _ => name,
    }
}

/// Remember `foo` as a mock of `IFoo` when `node` creates a `Mock<IFoo>` assigned to `foo`
/// (`var foo = new Mock<IFoo>()`, `_foo = new Mock<IFoo>()`, `Mock<IFoo> foo = new()`).
fn csharp_record_mock<'a, 't>(node: Node<'t>, ty_text: &str, ctx: &mut ExtractCtx<'a, 't>) {
    let Some(inner) = ty_text.trim().strip_prefix("Mock<").and_then(|r| r.strip_suffix('>')) else {
        return;
    };
    let mocked = clean_java_csharp_type_name(inner);
    if mocked.is_empty() {
        return;
    }
    let mut cur = ctx.parent_of(node);
    for _ in 0..3 {
        let Some(p) = cur else { return };
        let name = match ctx.kind_of(p) {
            "variable_declarator" => p.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n).trim()),
            "assignment_expression" => p
                .child_by_field_id(ctx.ids.f_left)
                .map(|n| ctx.text(n).trim())
                .map(|t| t.rsplit('.').next().unwrap_or(t)),
            _ => None,
        };
        if let Some(name) = name.filter(|n| is_ident(n)) {
            ctx.cs_mock_types.insert(name.to_string(), mocked);
            return;
        }
        cur = ctx.parent_of(p);
    }
}

/// The single parameter of the lambda that is the first argument of the call `node`
/// (`ds` in `mock.Setup(ds => ...)`).
fn csharp_first_lambda_param<'a, 't>(node: Node<'t>, ctx: &ExtractCtx<'a, 't>) -> Option<(&'a str, (usize, usize))> {
    let args = node.child_by_field_id(ctx.ids.f_arguments)?;
    let mut c = args.walk();
    let first = args.named_children(&mut c).find(|a| ctx.kind_of(*a) == "argument")?;
    let lambda = first.named_child(0).filter(|l| ctx.kind_of(*l) == "lambda_expression")?;
    let params = lambda.child_by_field_id(ctx.ids.f_parameters)?;
    let name = match ctx.kind_of(params) {
        "implicit_parameter" | "identifier" => ctx.text(params).trim(),
        "parameter_list" => {
            let mut pc = params.walk();
            let mut ps = params.named_children(&mut pc).filter(|p| ctx.kind_of(*p) == "parameter");
            let (Some(p), None) = (ps.next(), ps.next()) else { return None };
            ctx.text(p.child_by_field_id(ctx.ids.f_name)?).trim()
        }
        _ => return None,
    };
    is_ident(name).then_some((name, (lambda.start_byte(), lambda.end_byte())))
}

/// Test, ASP.NET, serialization and annotation attributes of the .NET libraries, which a repo
/// does not declare: recording each use (Jellyfin: about 10k) as a constructor call only cost
/// parse and resolve time.
fn csharp_framework_attribute(name: &str) -> bool {
    matches!(
        name,
        "Fact" | "Theory" | "InlineData" | "MemberData" | "ClassData" | "Trait" | "Collection"
            | "Test" | "TestCase" | "TestCaseSource" | "TestFixture" | "SetUp" | "TearDown" | "OneTimeSetUp"
            | "OneTimeTearDown" | "TestMethod" | "TestClass" | "TestInitialize" | "TestCleanup" | "DataRow"
            | "DataTestMethod" | "FromQuery" | "FromRoute" | "FromBody" | "FromForm" | "FromHeader"
            | "FromServices" | "HttpGet" | "HttpPost" | "HttpPut" | "HttpDelete" | "HttpPatch" | "HttpHead"
            | "HttpOptions" | "Route" | "ApiController" | "ProducesResponseType" | "Produces" | "Consumes"
            | "AllowAnonymous" | "ApiExplorerSettings" | "NonAction" | "JsonPropertyName" | "JsonIgnore"
            | "JsonConverter" | "JsonInclude" | "JsonConstructor" | "JsonExtensionData" | "JsonProperty"
            | "XmlElement" | "XmlIgnore" | "XmlArray" | "XmlArrayItem" | "XmlRoot" | "DataMember"
            | "DataContract" | "IgnoreDataMember" | "Required" | "StringLength" | "MaxLength" | "MinLength"
            | "Range" | "Key" | "Column" | "Table" | "NotMapped" | "ForeignKey" | "DefaultValue" | "Description"
            | "DisplayName" | "Browsable" | "EditorBrowsable" | "Obsolete" | "Serializable" | "NonSerialized"
            | "Flags" | "DllImport" | "LibraryImport" | "MethodImpl" | "StructLayout" | "SuppressMessage"
            | "UnconditionalSuppressMessage" | "DebuggerDisplay" | "DebuggerStepThrough" | "DebuggerHidden"
            | "CallerMemberName" | "CallerFilePath" | "CallerLineNumber" | "NotNull" | "MaybeNull"
            | "NotNullWhen" | "MaybeNullWhen" | "NotNullIfNotNull" | "MemberNotNull" | "DoesNotReturn"
            | "AllowNull" | "DisallowNull" | "EnumeratorCancellation" | "Conditional" | "AttributeUsage"
            | "CompilerGenerated" | "GeneratedCode" | "ExcludeFromCodeCoverage" | "InternalsVisibleTo"
            | "ThreadStatic" | "Pure" | "Experimental" | "SetsRequiredMembers" | "ModuleInitializer"
    )
}

/// A C# receiver chain of names, member accesses and calls as `a.b().c()` (generic arguments
/// and call arguments dropped), or `None` for anything else.
fn csharp_chain_receiver<'a, 't>(n: Node<'t>, ctx: &ExtractCtx<'a, 't>, depth: usize) -> Option<String> {
    let mut out = String::new();
    csharp_chain_into(n, ctx, depth, &mut out).then_some(out)
}

/// How many types the brackets at the end of a text name: 2 for `Map<int, List<string>>`.
pub(crate) fn type_arg_count(text: &str) -> u8 {
    let text = text.trim_end().trim_end_matches('?');
    if !text.ends_with('>') {
        return 0;
    }
    let (mut depth, mut count) = (0, 1u8);
    for c in text.chars().rev() {
        match c {
            '>' | ')' | ']' => depth += 1,
            '<' if depth == 1 => return count,
            '<' | '(' | '[' => depth -= 1,
            ',' if depth == 1 => count = count.saturating_add(1),
            _ => {}
        }
    }
    0
}

/// `ParsedCall::labels` of a C# call that names types: how many for the method, and how many for the
/// class that it is called on or makes. `Policy<int>.Handle<E>()` is `@targs:1,1`. Then the one type that
/// is named in the call before it: `services.GetService<Foo>().Run()` is `@targs:0,0:Foo`.
fn csharp_type_args(method: &str, class: &str) -> Option<Box<str>> {
    let (method, class) = (type_arg_count(method), type_arg_count(class));
    (method > 0 || class > 0).then(|| format!("{CSHARP_TYPE_ARGS}{method},{class}").into())
}

/// The receiver and the name of `a.B` or `a?.B`.
fn csharp_member<'t>(n: Node<'t>, ctx: &ExtractCtx) -> Option<(Node<'t>, Node<'t>)> {
    match ctx.kind_of(n) {
        "member_access_expression" => {
            Some((n.child_by_field_id(ctx.ids.f_expression)?, n.child_by_field_id(ctx.ids.f_name)?))
        }
        "conditional_access_expression" => {
            let binding = n.named_child(n.named_child_count().checked_sub(1)? as u32)?;
            let name = binding.child_by_field_id(ctx.ids.f_name)?;
            (ctx.kind_of(binding) == "member_binding_expression").then_some((n.named_child(0)?, name))
        }
        _ => None,
    }
}

fn csharp_chain_into<'a, 't>(n: Node<'t>, ctx: &ExtractCtx<'a, 't>, depth: usize, out: &mut String) -> bool {
    if depth > 12 {
        return false;
    }
    match ctx.kind_of(n) {
        "identifier" => {
            out.push_str(ctx.text(n).trim());
            true
        }
        // `new Builder().Add(..).Build()`
        "object_creation_expression" if depth > 0 => {
            let ty = n.child_by_field_id(ctx.ids.f_type).map_or(String::new(), |ty| clean_java_csharp_type_name(ctx.text(ty)));
            out.push_str(&ty);
            !ty.is_empty()
        }
        "generic_name" => {
            let t = strip_cpp_template_args(ctx.text(n).trim());
            if !is_ident(&t) {
                return false;
            }
            out.push_str(&t);
            true
        }
        "member_access_expression" | "conditional_access_expression" => {
            let Some((e, nm)) = csharp_member(n, ctx) else { return false };
            if !csharp_chain_into(e, ctx, depth + 1, out) {
                return false;
            }
            let name = strip_cpp_template_args(ctx.text(nm).trim());
            if !is_ident(&name) {
                return false;
            }
            out.push('.');
            out.push_str(&name);
            true
        }
        "invocation_expression" => {
            let Some(f) = n.child_by_field_id(ctx.ids.f_function) else { return false };
            if !csharp_chain_into(f, ctx, depth + 1, out) {
                return false;
            }
            out.push_str("()");
            true
        }
        _ => false,
    }
}

/// The types of a Java call's arguments where the syntax shows them (`"a"` String, `1` int, a
/// variable's declared type, `new X(..)` X, `new byte[]{..}` byte[], `(T) x` T,
/// `X.getInstance(..)` X), `?` elsewhere, as
/// `@jargs:String,?,X`; `None` when no argument shows its type. Same-arity overloads are told
/// apart by them.
fn java_arg_type_hints<'a, 't>(call: Node<'t>, ctx: &ExtractCtx<'a, 't>) -> Option<Box<str>> {
    let args = call.child_by_field_id(ctx.ids.f_arguments)?;
    let mut cur = args.walk();
    let mut out = String::from("@jargs:");
    let mut any = false;
    let mut n = 0usize;
    for a in args.named_children(&mut cur) {
        let k = ctx.kind_of(a);
        if matches!(k, "line_comment" | "block_comment") {
            continue;
        }
        let hint: Option<String> = match k {
            "string_literal" | "text_block" => Some("String".into()),
            "decimal_integer_literal" | "hex_integer_literal" | "octal_integer_literal" | "binary_integer_literal" => {
                let t = ctx.text(a).trim();
                Some(if t.ends_with(['l', 'L']) { "long" } else { "int" }.into())
            }
            "decimal_floating_point_literal" => {
                let t = ctx.text(a).trim();
                Some(if t.ends_with(['f', 'F']) { "float" } else { "double" }.into())
            }
            "character_literal" => Some("char".into()),
            "true" | "false" => Some("boolean".into()),
            "identifier" => ctx.java_local_hint(ctx.text(a).trim(), a.start_byte()).map(str::to_string),
            "object_creation_expression" => {
                let mut c2 = a.walk();
                let anon = a.named_children(&mut c2).any(|c| ctx.kind_of(c) == "class_body");
                a.child_by_field_id(ctx.ids.f_type)
                    .map(|t| clean_java_csharp_type_name(ctx.text(t)))
                    .filter(|t| !anon && !t.is_empty())
                    .map(|t| t.rsplit('.').next().unwrap_or(&t).to_string())
            }
            // `new byte[n][]`, `new int[][]{..}`.
            "array_creation_expression" => a.child_by_field_id(ctx.ids.f_type).and_then(|t| {
                let mut c2 = a.walk();
                let dims: usize = a
                    .named_children(&mut c2)
                    .filter(|d| matches!(ctx.kind_of(*d), "dimensions" | "dimensions_expr"))
                    .map(|d| if ctx.kind_of(d) == "dimensions" { ctx.text(d).matches('[').count() } else { 1 })
                    .sum();
                crate::java_overload::hint_of_type(ctx.text(t), dims)
            }),
            "cast_expression" => a
                .child_by_field_id(ctx.ids.f_type)
                .and_then(|t| crate::java_overload::hint_of_type(ctx.text(t), 0)),
            // `MessageDigest.getInstance(..)`, `Charset.forName(..)`: a static factory of its class.
            "method_invocation" => {
                let obj = a.child_by_field_id(ctx.ids.f_object);
                let name = a.child_by_field_id(ctx.ids.f_name).map(|nm| ctx.text(nm).trim());
                match (obj, name) {
                    (Some(o), Some(nm))
                        if ctx.kind_of(o) == "identifier"
                            && matches!(nm, "getInstance" | "valueOf" | "forName" | "newInstance") =>
                    {
                        let t = ctx.text(o).trim();
                        t.starts_with(|c: char| c.is_ascii_uppercase()).then(|| t.to_string())
                    }
                    (Some(o), Some(nm)) if a.child_by_field_id(ctx.ids.f_arguments).is_some_and(|args| args.named_child_count() == 0) => {
                        let of = (ctx.kind_of(o) == "identifier").then(|| ctx.java_local_hint(ctx.text(o).trim(), a.start_byte()));
                        let ty = crate::java_overload::jdk_result(of.flatten(), nm);
                        // Every class has these two.
                        let is_sure = matches!(nm, "toString" | "hashCode");
                        let ty = ty.map(|ty| if is_sure { ty.to_string() } else { format!("{}{nm}():{ty}", crate::java_overload::JDK_HINT) });
                        ty.or_else(|| java_result_of(Some(o), nm, ctx))
                    }
                    (of, Some(nm)) => java_result_of(of, nm, ctx),
                    _ => None,
                }
            }
            "field_access" => {
                let class = a.child_by_field_id(ctx.ids.f_object).map(|o| ctx.text(o).trim());
                let name = a.child_by_field_id(ctx.ids.f_field).map(|f| ctx.text(f).trim());
                let class = class.zip(name).and_then(|(class, name)| Some((class, crate::java_overload::jdk_constant(class, name)?)));
                class.map(|(class, ty)| format!("{}{class}:{ty}", crate::java_overload::JDK_HINT))
            }
            _ => None,
        };
        if n > 0 {
            out.push(',');
        }
        n += 1;
        match hint {
            Some(h) if !h.contains(',') => {
                out.push_str(&h);
                any = true;
            }
            _ => out.push('?'),
        }
        if n > 12 {
            return None;
        }
    }
    any.then(|| out.into_boxed_str())
}

/// `=FileTimes.toInstant` for the call `FileTimes.toInstant(..)`, `=.toInstant` for `toInstant(..)`.
fn java_result_of<'t>(on: Option<Node<'t>>, name: &str, ctx: &ExtractCtx<'_, 't>) -> Option<String> {
    let class = match on.map(|on| (ctx.kind_of(on), ctx.text(on).trim())) {
        None | Some(("this", _)) => "",
        Some(("identifier", class)) if class.starts_with(|c: char| c.is_ascii_uppercase()) => class,
        _ => return None,
    };
    Some(format!("{}{class}.{name}", crate::java_overload::RESULT_HINT))
}

/// A Java call-on-call receiver rooted at a type as a chain (`Ordering.natural()`), so the
/// resolver follows each step's return type. `None` when a step is not a plain identifier, field
/// or call.
fn java_chain_receiver<'a, 't>(n: Node<'t>, ctx: &ExtractCtx<'a, 't>) -> Option<String> {
    fn into<'a, 't>(n: Node<'t>, ctx: &ExtractCtx<'a, 't>, depth: usize, out: &mut String) -> bool {
        if depth > 12 {
            return false;
        }
        match ctx.kind_of(n) {
            "identifier" | "this" => {
                out.push_str(ctx.text(n).trim());
                true
            }
            "field_access" => {
                let (Some(o), Some(f)) = (
                    n.child_by_field_id(ctx.ids.f_object),
                    n.child_by_field_id(ctx.ids.f_field),
                ) else {
                    return false;
                };
                if !into(o, ctx, depth + 1, out) {
                    return false;
                }
                out.push('.');
                out.push_str(ctx.text(f).trim());
                true
            }
            "method_invocation" => {
                let Some(nm) = n.child_by_field_id(ctx.ids.f_name) else { return false };
                if let Some(o) = n.child_by_field_id(ctx.ids.f_object) {
                    if !into(o, ctx, depth + 1, out) {
                        return false;
                    }
                    out.push('.');
                }
                out.push_str(ctx.text(nm).trim());
                out.push_str("()");
                true
            }
            // `new Tester().configure(..).run()`: the chain starts at an instance of `Tester`.
            // Not an anonymous class, whose methods are not the named type's.
            "object_creation_expression" if depth > 0 => {
                let Some(ty) = n.child_by_field_id(ctx.ids.f_type) else { return false };
                let mut cur = n.walk();
                if n.named_children(&mut cur).any(|c| ctx.kind_of(c) == "class_body") {
                    return false;
                }
                let ty = clean_java_csharp_type_name(ctx.text(ty));
                if ty.is_empty() || ty.contains('.') {
                    return false;
                }
                out.push_str(&ty);
                true
            }
            _ => false,
        }
    }
    let mut out = String::new();
    if !(into(n, ctx, 0, &mut out) && out.contains('.')) {
        return None;
    }
    // A static chain (`Type.factory().m()`) is typed step by step from the type.
    if out.starts_with(|c: char| c.is_ascii_uppercase()) {
        return Some(out);
    }
    // An instance chain on a field or local (`delegate.getComparator().m()`, `this.a.b().m()`):
    // the resolver types it from the root's declared type, and when a step has no known return
    // type, by the last step's name without assuming the caller's own class is the receiver
    // (the last name alone, `getComparator`, read as `this.getComparator()`).
    let chain = out.strip_prefix("this.").unwrap_or(&out);
    let root = chain.split('.').next().unwrap_or("");
    (chain.contains('.')
        && chain.ends_with("()")
        && root != "this"
        && root != "super"
        && root.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
        && is_ident(root))
    .then(|| chain.to_string())
}

fn clean_java_csharp_receiver(raw: &str) -> String {
    // `in`.close() in Kotlin and Swift
    if raw.contains('`') {
        return clean_java_csharp_receiver(&raw.replace('`', ""));
    }
    let trimmed = raw.trim();
    if matches!(trimmed, "this" | "super" | "base") {
        return trimmed.to_string();
    }
    // Preserve clean dotted identifier chains (`IOCase.SYSTEM`, `order.Customer`, `this.a.b`)
    // without shortening `IOCase.SYSTEM` to `SYSTEM`.
    let no_this = trimmed.strip_prefix("this.").unwrap_or(trimmed);
    if !no_this.is_empty()
        && no_this.contains('.')
        && !no_this.contains('(')
        && !no_this.contains('[')
        && !no_this.contains(' ')
        && no_this.split('.').all(|seg| !seg.is_empty() && is_ident(seg))
    {
        return no_this.to_string();
    }
    clean_receiver(trimmed)
}

fn extract_java_csharp_exported(node: Node, ctx: &ExtractCtx) -> bool {
    if ctx.language == Language::Java {
        let mut cur = node.walk();
        for ch in node.named_children(&mut cur) {
            if ctx.kind_of(ch) == "modifiers" {
                let mut mcur = ch.walk();
                let mut saw_private = false;
                let mut saw_pub = false;
                for mch in ch.children(&mut mcur) {
                    if !mch.is_named() {
                        match ctx.text(mch).trim() {
                            "public" | "protected" => saw_pub = true,
                            "private" => saw_private = true,
                            _ => {}
                        }
                    }
                }
                if saw_pub {
                    return true;
                }
                if saw_private {
                    return false;
                }
                break;
            }
        }
        return ctx.in_interface_depth > 0;
    }
    // C#
    let mut cur = node.walk();
    let mut saw_private = false;
    let mut saw_pub = false;
    for ch in node.named_children(&mut cur) {
        if ctx.kind_of(ch) == "modifier" {
            match ctx.text(ch).trim() {
                "public" | "internal" | "protected" => saw_pub = true,
                "private" => saw_private = true,
                _ => {}
            }
        }
    }
    if saw_pub {
        true
    } else if saw_private {
        false
    } else {
        ctx.in_interface_depth > 0
    }
}

fn extract_java_supertypes(node: Node, ctx: &ExtractCtx) -> Vec<String> {
    let mut out = Vec::new();
    let mut push_ty = |raw: &str| {
        let clean = java_type_name(raw).replace("::", ".");
        if !clean.is_empty() && !out.contains(&clean) {
            out.push(clean);
        }
    };
    let mut collect_types_in = |container: Node| {
        let mut cur = container.walk();
        for ch in container.named_children(&mut cur) {
            let ck = ctx.kind_of(ch);
            if ck == "type_list" {
                let mut tcur = ch.walk();
                for tch in ch.named_children(&mut tcur) {
                    push_ty(ctx.text(tch));
                }
            } else if matches!(
                ck,
                "type_identifier" | "generic_type" | "scoped_type_identifier"
            ) {
                push_ty(ctx.text(ch));
            }
        }
    };
    if let Some(sc) = node.child_by_field_id(ctx.ids.f_superclass) {
        collect_types_in(sc);
    }
    if let Some(ifaces) = node.child_by_field_id(ctx.ids.f_interfaces) {
        collect_types_in(ifaces);
    }
    let mut cur = node.walk();
    for ch in node.named_children(&mut cur) {
        if matches!(
            ctx.kind_of(ch),
            "superclass" | "super_interfaces" | "extends_interfaces"
        ) {
            collect_types_in(ch);
        }
    }
    out
}

/// `class Cache<T> : Policy<T>`: how many types the class has and how many it gives to its base, as
/// the pseudo-field `Policy` of `@base:Cache`, with `1>1` as the type. Only if there are any.
fn record_csharp_base_types<'a, 't>(class: Node<'t>, ctx: &mut ExtractCtx<'a, 't>) {
    let Some(name) = class.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n).trim()) else { return };
    let mut cur = class.walk();
    let mut own = 0;
    for part in class.named_children(&mut cur) {
        match ctx.kind_of(part) {
            "type_parameter_list" => own = type_arg_count(ctx.text(part)),
            "base_list" => {
                let mut cur = part.walk();
                for base in part.named_children(&mut cur) {
                    let written = ctx.text(base).split('(').next().unwrap_or("").trim();
                    let count = type_arg_count(written);
                    let base = clean_java_csharp_type_name(written);
                    if (own > 0 || count > 0) && !base.is_empty() {
                        ctx.field_types.push((format!("{CSHARP_BASE}{}", ctx.qualify(name)), base, format!("{own}>{count}")));
                    }
                }
            }
            _ => {}
        }
    }
}

fn extract_csharp_supertypes(node: Node, ctx: &ExtractCtx) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = node.walk();
    for ch in node.named_children(&mut cur) {
        if ctx.kind_of(ch) == "base_list" {
            let mut bcur = ch.walk();
            for bch in ch.named_children(&mut bcur) {
                let raw = ctx.text(bch).trim();
                // Strip record primary-ctor args `Base(x, y)` before cleaning type name
                let head = raw.split('(').next().unwrap_or(raw).trim();
                let clean = clean_java_csharp_type_name(head);
                if !clean.is_empty() && !out.contains(&clean) {
                    out.push(clean);
                }
            }
        }
    }
    out
}

/// `T`, `TResult`: named like a type parameter.
pub(crate) fn is_csharp_type_param(ty: &str) -> bool {
    let rest = ty.strip_prefix('T');
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with(|c: char| c.is_ascii_uppercase())) && !ty.contains('<')
}

/// The name of a C# type with its type arguments: `Policy<TResult>`. `Foo[]` is `Array<Foo>`.
pub(crate) fn csharp_type_name(raw: &str) -> String {
    let text = raw.trim().trim_end_matches('?');
    if let Some(list) = text.strip_suffix(']').and_then(|text| text.rfind('[').map(|at| &text[..at])) {
        let element: String = list.split_whitespace().collect();
        return format!("Array<{element}>");
    }
    let mut name = clean_java_csharp_type_name(text);
    if name.is_empty() || !text.ends_with('>') {
        return name;
    }
    let mut depth = 0;
    let open = text.char_indices().rev().find(|(_, c)| {
        depth += match c {
            '>' => 1,
            '<' => -1,
            _ => 0,
        };
        depth == 0
    });
    name.extend(text[open.map_or(text.len(), |(at, _)| at)..].chars().filter(|c| !c.is_whitespace()));
    name
}

/// The type of a C# variable that starts as `value`, or what it depends on where the file does not
/// say: `@made:12:Create<Foo>` is what the call of `Create` on line 12 gives, `@of:12:options.Retry`
/// the value there, `@await:` what waiting for it gives, `@each:` an element of it, `@at:` what
/// `[..]` gives and `@get:Name:` its property. `@local` is not known.
fn csharp_value<'a, 't>(mut value: Node<'t>, ctx: &ExtractCtx<'a, 't>) -> String {
    let unknown = || "@local".to_string();
    // `(a.b())`, `a!`
    while let Some(inner) = value.named_child(0).filter(|_| {
        matches!(ctx.kind_of(value), "parenthesized_expression" | "postfix_unary_expression" | "with_expression")
    }) {
        value = inner;
    }
    let on = |mark: &str, inner: Option<Node<'t>>| {
        let inner = inner.map_or_else(unknown, |inner| csharp_value(inner, ctx));
        if inner == "@local" { inner } else { [mark, &inner].concat() }
    };
    let row = value.start_position().row + 1;
    match ctx.kind_of(value) {
        "object_creation_expression" | "cast_expression" | "default_expression" | "array_creation_expression" => {
            let ty = value.child_by_field_id(ctx.ids.f_type).map_or(String::new(), |ty| ctx.csharp_type(ctx.text(ty)));
            if ty.is_empty() { unknown() } else { ty }
        }
        "as_expression" => {
            let ty = value.child_by_field_id(ctx.ids.f_right).map_or(String::new(), |ty| ctx.csharp_type(ctx.text(ty)));
            if ty.is_empty() { unknown() } else { ty }
        }
        "await_expression" => {
            // `await a.b().ConfigureAwait(false)`
            let made = value.named_child(0);
            let waited = made.and_then(|n| n.child_by_field_id(ctx.ids.f_function)).and_then(|n| csharp_member(n, ctx));
            let waited = waited.filter(|(_, name)| ctx.text(*name) == "ConfigureAwait").map(|(on, _)| on);
            on("@await:", waited.or(made))
        }
        "invocation_expression" => {
            let Some(function) = value.child_by_field_id(ctx.ids.f_function) else { return unknown() };
            let is_bare = matches!(ctx.kind_of(function), "identifier" | "generic_name");
            let name = csharp_member(function, ctx).map(|(_, name)| name).or(is_bare.then_some(function));
            let Some(name) = name else { return unknown() };
            let mut text: String = ctx.text(name).split_whitespace().collect();
            if type_arg_count(&text) == 1 {
                let (method, arg) = text.split_once('<').unwrap_or((&text, ""));
                text = format!("{method}<{}>", ctx.csharp_type(arg.trim_end_matches('>')));
            }
            let is_name = is_ident(text.split('<').next().unwrap_or(""));
            if is_name { format!("@made:{}:{text}", name.start_position().row + 1) } else { unknown() }
        }
        "element_access_expression" => on("@at:", value.child_by_field_id(ctx.ids.f_expression)),
        "binary_expression" if value.child(1).is_some_and(|op| ctx.text(op) == "??") => on("", value.child_by_field_id(ctx.ids.f_left)),
        "conditional_expression" => {
            let branch = |name: &str| value.child_by_field_name(name).filter(|n| ctx.kind_of(*n) != "null_literal");
            match (branch("consequence"), branch("alternative")) {
                (Some(a), Some(b)) => Some(csharp_value(a, ctx)).filter(|a| *a == csharp_value(b, ctx)).unwrap_or_else(unknown),
                (a, b) => on("", a.or(b)),
            }
        }
        "identifier" => format!("@of:{row}:{}", ctx.text(value).trim()),
        "this" | "this_expression" => format!("@of:{row}:this"),
        "member_access_expression" | "conditional_access_expression" => {
            let path: String = ctx.text(value).chars().filter(|c| !c.is_whitespace() && !matches!(c, '?' | '!')).collect();
            if path.split('.').all(is_ident) {
                return format!("@of:{row}:{path}");
            }
            let Some((of, name)) = csharp_member(value, ctx) else { return unknown() };
            on(&format!("@get:{}:", ctx.text(name).trim()), Some(of))
        }
        _ => unknown(),
    }
}

/// `csharp_value` of the variable in `map.TryGetValue(key, out var foo)`: what `map[key]` gives.
fn csharp_out_value<'a, 't>(declared: Node<'t>, ctx: &ExtractCtx<'a, 't>) -> String {
    let call = ctx.parent_of(declared).and_then(|argument| ctx.parent_of(argument)).and_then(|list| ctx.parent_of(list));
    let function = call.and_then(|call| call.child_by_field_id(ctx.ids.f_function));
    let of = function.and_then(|function| csharp_member(function, ctx)).filter(|(_, name)| {
        matches!(ctx.text(*name), "TryGetValue" | "TryRemove" | "TryDequeue" | "TryPeek" | "TryPop" | "TryTake")
    });
    let of = of.map(|(of, _)| csharp_value(of, ctx)).filter(|of| of != "@local");
    of.map_or_else(|| "@local".to_string(), |of| format!("@at:{of}"))
}

fn infer_java_rhs_type(cur: Node, ctx: &ExtractCtx) -> Option<String> {
    match ctx.kind_of(cur) {
        "object_creation_expression" => {
            cur.child_by_field_id(ctx.ids.f_type).map(|ty| java_type_name(ctx.text(ty))).filter(|s| !s.is_empty())
        }
        "method_invocation" => {
            let obj = cur.child_by_field_id(ctx.ids.f_object)?;
            let mn = cur
                .child_by_field_id(ctx.ids.f_name)
                .map(|n| ctx.text(n).trim())
                .unwrap_or("");
            let ty = clean_java_csharp_type_name(ctx.text(obj));
            let is_factory = matches!(
                mn,
                "of" | "create" | "newInstance" | "getInstance" | "builder" | "parse" | "from" | "valueOf" | "open"
            );
            if is_factory
                && ty
                    .chars()
                    .next()
                    .map(|c| c.is_ascii_uppercase())
                    .unwrap_or(false)
            {
                Some(ty)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn emit_extra_java_csharp_symbols<'a, 't>(
    node: Node<'t>,
    kind: &str,
    ctx: &mut ExtractCtx<'a, 't>,
) {
    let exported = extract_java_csharp_exported(node, ctx);
    let start_line = node.start_position().row + 1;
    let end_line = node.end_position().row + 1;
    match (ctx.language, kind) {
        (Language::Java, "field_declaration" | "constant_declaration") => {
            let mut cur = node.walk();
            for ch in node.named_children(&mut cur) {
                if ctx.kind_of(ch) == "variable_declarator" {
                    if let Some(vn) = ch.child_by_field_id(ctx.ids.f_name) {
                        let name = ctx.text(vn).trim();
                        if is_ident(name) {
                            ctx.symbols.push(make_sym(
                                name,
                                SymbolKind::Field,
                                start_line,
                                end_line,
                                exported,
                                Vec::new(),
                                node,
                                ctx,
                            ));
                        }
                    }
                }
            }
        }
        (Language::Java, "record_declaration") => {
            if let Some(params) = node.child_by_field_id(ctx.ids.f_parameters) {
                let mut cur = params.walk();
                for ch in params.named_children(&mut cur) {
                    if ctx.kind_of(ch) == "formal_parameter" {
                        if let Some(nn) = ch.child_by_field_id(ctx.ids.f_name) {
                            let name = ctx.text(nn).trim();
                            if is_ident(name) {
                                let sl = ch.start_position().row + 1;
                                let el = ch.end_position().row + 1;
                                ctx.symbols.push(make_sym(
                                    name,
                                    SymbolKind::Field,
                                    sl,
                                    el,
                                    true,
                                    Vec::new(),
                                    ch,
                                    ctx,
                                ));
                            }
                        }
                    }
                }
            }
        }
        (Language::CSharp, "field_declaration" | "event_field_declaration") => {
            let mut cur = node.walk();
            for ch in node.named_children(&mut cur) {
                if ctx.kind_of(ch) == "variable_declaration" {
                    let mut vcur = ch.walk();
                    for vch in ch.named_children(&mut vcur) {
                        if ctx.kind_of(vch) == "variable_declarator" {
                            if let Some(vn) = vch.child_by_field_id(ctx.ids.f_name) {
                                let name = ctx.text(vn).trim();
                                if is_ident(name) {
                                    ctx.symbols.push(make_sym(
                                        name,
                                        SymbolKind::Field,
                                        start_line,
                                        end_line,
                                        exported,
                                        Vec::new(),
                                        node,
                                        ctx,
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }
        (Language::CSharp, "record_declaration") => {
            let mut cur = node.walk();
            for ch in node.named_children(&mut cur) {
                if ctx.kind_of(ch) == "parameter_list" {
                    let mut pcur = ch.walk();
                    for pch in ch.named_children(&mut pcur) {
                        if ctx.kind_of(pch) == "parameter" {
                            if let Some(nn) = pch.child_by_field_id(ctx.ids.f_name) {
                                let name = ctx.text(nn).trim();
                                if is_ident(name) {
                                    let sl = pch.start_position().row + 1;
                                    let el = pch.end_position().row + 1;
                                    ctx.symbols.push(make_sym(
                                        name,
                                        SymbolKind::Property,
                                        sl,
                                        el,
                                        true,
                                        Vec::new(),
                                        pch,
                                        ctx,
                                    ));
                                }
                            }
                        }
                    }
                    break;
                }
            }
        }
        _ => {}
    }
}

fn is_cpp_keyword(s: &str) -> bool {
    matches!(
        s,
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

fn is_c_primitive_type(s: &str) -> bool {
    matches!(
        s,
        "void"
            | "bool"
            | "char"
            | "short"
            | "int"
            | "long"
            | "float"
            | "double"
            | "signed"
            | "unsigned"
            | "auto"
            | "size_t"
            | "ptrdiff_t"
            | "int8_t"
            | "int16_t"
            | "int32_t"
            | "int64_t"
            | "uint8_t"
            | "uint16_t"
            | "uint32_t"
            | "uint64_t"
            | "intptr_t"
            | "uintptr_t"
            | "wchar_t"
            | "char8_t"
            | "char16_t"
            | "char32_t"
    )
}

fn strip_cpp_template_args(raw: &str) -> Cow<'_, str> {
    let trimmed = raw.trim();
    if trimmed.starts_with("operator") || !trimmed.contains('<') {
        return Cow::Borrowed(trimmed);
    }
    let mut out = String::with_capacity(trimmed.len());
    let mut depth = 0i32;
    let bytes = trimmed.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if depth == 0 && trimmed[i..].starts_with("operator") {
            out.push_str(&trimmed[i..]);
            break;
        }
        match bytes[i] {
            b'<' => depth += 1,
            b'>' if depth > 0 => depth -= 1,
            _ if depth == 0 => {
                if let Some(ch) = trimmed[i..].chars().next() {
                    out.push(ch);
                    i += ch.len_utf8();
                    continue;
                }
            }
            _ => {}
        }
        i += 1;
    }
    Cow::Owned(out.trim().to_string())
}

fn clean_cpp_type_name(raw: &str) -> String {
    let stripped = strip_cpp_template_args(raw);
    let mut s = stripped.trim();
    loop {
        let prev = s;
        for kw in [
            "const ",
            "volatile ",
            "mutable ",
            "static ",
            "extern ",
            "typename ",
            "struct ",
            "class ",
            "enum ",
            "union ",
        ] {
            if let Some(r) = s.strip_prefix(kw) {
                s = r.trim_start();
            }
        }
        if s == prev {
            break;
        }
    }
    let trimmed = s
        .trim_end_matches(|c: char| matches!(c, '*' | '&' | ' '))
        .trim();
    let tail = trimmed.rsplit_cc().next().unwrap_or(trimmed).trim();
    if tail.is_empty() || is_c_primitive_type(tail) || is_cpp_keyword(tail) {
        String::new()
    } else {
        tail.to_string()
    }
}

/// The type of a C++ value, by `clean_cpp_type_name`. That of a pointer class keeps what it points
/// to (`const std::shared_ptr<const CBlock>&` is `shared_ptr<CBlock>`), another one of the standard
/// library its `std::` and what `[]` gives (`std::vector<shared_ptr<CBlock>>`), or `second` of a
/// pair. An iterator is what it stands on.
fn cpp_value_type(raw: &str) -> String {
    cpp_type_text(raw, 0)
}

fn cpp_type_text(raw: &str, depth: usize) -> String {
    // No receiver goes that deep into a type.
    if depth > 8 {
        return String::new();
    }
    let inner = |arg: &str| cpp_type_text(arg, depth + 1);
    let outer = clean_cpp_type_name(raw);
    if !crate::resolver::is_cpp_pointer_class(&outer) {
        let mut words = raw.split_whitespace().filter(|w| !matches!(*w, "const" | "static" | "extern" | "typename" | "mutable" | "volatile"));
        let standard = words.next().is_some_and(|w| w.trim_start_lit("::").starts_with("std::"));
        if !standard || outer.is_empty() {
            return outer;
        }
        let list = raw.split('<').next().unwrap_or(raw).rsplit_cc().next().unwrap_or(raw);
        let pairs = list.ends_with("map") || list == "pair";
        let held = cpp_template_arg(raw, usize::from(pairs)).map(inner).filter(|held| !held.is_empty());
        let Some(held) = held else { return format!("std::{outer}") };
        // `std::vector<Row>::iterator it`
        let inside = matches!(outer.as_str(), "iterator" | "const_iterator" | "reverse_iterator" | "value_type" | "reference" | "const_reference");
        return match (inside && list != outer, pairs) {
            (true, false) => held,
            (true, true) => format!("std::pair<{held}>"),
            _ => format!("std::{outer}<{held}>"),
        };
    }
    match cpp_template_arg(raw, 0).map(inner) {
        Some(held) if !held.is_empty() => format!("{outer}<{held}>"),
        _ => outer,
    }
}

/// Template argument number `at` of the first template in `raw`.
fn cpp_template_arg(raw: &str, at: usize) -> Option<&str> {
    let args = &raw[raw.find('<')? + 1..];
    let (mut depth, mut start, mut seen) = (0i32, 0usize, 0usize);
    for (i, c) in args.char_indices() {
        match c {
            '<' | '(' => depth += 1,
            ')' => depth -= 1,
            '>' if depth > 0 => depth -= 1,
            ',' | '>' if depth == 0 => {
                if seen == at {
                    return Some(&args[start..i]);
                }
                if c == '>' {
                    return None;
                }
                seen += 1;
                start = i + 1;
            }
            _ => {}
        }
    }
    None
}

fn extract_cpp_base_classes(node: Node, ctx: &ExtractCtx) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = node.walk();
    for ch in node.named_children(&mut cur) {
        if ctx.kind_of(ch) == "base_class_clause" {
            let mut bcur = ch.walk();
            for bch in ch.named_children(&mut bcur) {
                let bk = ctx.kind_of(bch);
                if matches!(
                    bk,
                    "type_identifier"
                        | "qualified_identifier"
                        | "template_type"
                        | "dependent_type"
                ) {
                    // `a::Base` keeps its namespace.
                    let name = collapse_whitespace(strip_cpp_template_args(ctx.text(bch)).trim());
                    let leaf = name.rsplit_cc().next().unwrap_or(&name).trim();
                    if !leaf.is_empty() && !is_cpp_keyword(leaf) && !out.contains(&name) {
                        out.push(name);
                    }
                }
            }
        }
    }
    out
}

/// The name of a function of a class that ends in `= 0`. Not of a field with that value.
fn cpp_pure_virtual_name(field: Node, ctx: &ExtractCtx) -> Option<String> {
    let value = field.named_child(field.named_child_count().checked_sub(1)? as u32)?;
    if ctx.kind_of(value) != "number_literal" || ctx.text(value) != "0" {
        return None;
    }
    let mut head = field.child_by_field_id(ctx.ids.f_declarator)?;
    while matches!(ctx.kind_of(head), "pointer_declarator" | "reference_declarator") {
        head = head.named_child(head.named_child_count().checked_sub(1)? as u32)?;
    }
    let name = head.child_by_field_id(ctx.ids.f_declarator).filter(|_| ctx.kind_of(head) == "function_declarator")?;
    let is_name = matches!(ctx.kind_of(name), "field_identifier" | "identifier" | "operator_name");
    extract_c_declarator_name(name, ctx).filter(|_| is_name)
}

/// C, C++: `CHECK(a == b);` with a `{ .. }` after it, which the syntax tree reads as a function `CHECK` when it does not
/// understand the arguments: the `;` is an error between them.
fn is_c_call_before_block(node: Node, ctx: &ExtractCtx) -> bool {
    let mut cursor = node.walk();
    let is_end = |part: Node| part.is_error() && ctx.text(part) == ";";
    node.child_by_field_name("type").is_none() && node.children(&mut cursor).any(is_end)
}

/// Recursively unwrap C/C++ declarators (`pointer_declarator`, `reference_declarator`,
/// `function_declarator`, `parenthesized_declarator`) to extract the function/method name,
/// including `operator_name`, `operator_cast`, and template-stripped `qualified_identifier`.
fn extract_c_declarator_name(node: Node, ctx: &ExtractCtx) -> Option<String> {
    match ctx.kind_of(node) {
        "identifier" | "field_identifier" | "destructor_name" | "operator_name" | "operator_cast" => {
            let s = collapse_whitespace(ctx.text(node).trim());
            // `operator <<` is `operator<<`.
            let sign = s.strip_prefix("operator ").filter(|sign| sign.starts_with(|c: char| c.is_ascii_punctuation() && !matches!(c, '"' | '_' | ':')));
            let s = sign.map_or_else(|| s.clone(), |sign| format!("operator{sign}"));
            (!s.is_empty()).then_some(s)
        }
        "qualified_identifier" => {
            let scope = node
                .child_by_field_id(ctx.ids.f_scope)
                .map(|n| strip_cpp_template_args(ctx.text(n)))
                .unwrap_or_default();
            let name = node
                .child_by_field_id(ctx.ids.f_name)
                .and_then(|n| extract_c_declarator_name(n, ctx))
                .unwrap_or_else(|| strip_cpp_template_args(ctx.text(node)).into_owned());
            if scope.is_empty() {
                (!name.is_empty()).then_some(name)
            } else if name.is_empty() {
                None
            } else {
                Some(format!("{}::{}", scope.trim_end_lit("::"), name))
            }
        }
        "template_function" | "template_method" => node
            .child_by_field_id(ctx.ids.f_name)
            .and_then(|n| extract_c_declarator_name(n, ctx)),
        _ => {
            if let Some(inner) = node.child_by_field_id(ctx.ids.f_declarator) {
                if let Some(n) = extract_c_declarator_name(inner, ctx) {
                    return Some(n);
                }
            }
            let mut cursor = node.walk();
            for ch in node.children(&mut cursor) {
                if matches!(
                    ctx.kind_of(ch),
                    "identifier"
                        | "field_identifier"
                        | "qualified_identifier"
                        | "destructor_name"
                        | "operator_name"
                        | "operator_cast"
                        | "template_function"
                        | "template_method"
                        | "function_declarator"
                        | "pointer_declarator"
                        | "reference_declarator"
                ) {
                    if let Some(n) = extract_c_declarator_name(ch, ctx) {
                        return Some(n);
                    }
                }
            }
            None
        }
    }
}

#[inline]
fn attr_text_is_cfg_test(raw: &str) -> bool {
    let check = |txt: &str| {
        txt.contains("cfg(test)")
            || (txt.contains("cfg(")
                && (txt.contains("(test,") || txt.contains(",test)") || txt.contains(",test,")))
    };
    if raw.contains(' ') {
        let compact = raw.replace(' ', "");
        check(&compact)
    } else {
        check(raw)
    }
}

#[inline]
fn attr_text_is_test(raw: &str) -> bool {
    let check = |txt: &str| {
        txt == "#[test]"
            || txt.contains("::test]")
            || txt.contains("rstest")
            || txt.contains("cfg(test)")
            || (txt.contains("cfg(")
                && (txt.contains("(test,") || txt.contains(",test)") || txt.contains(",test,")))
    };
    if raw.contains(' ') {
        let compact = raw.replace(' ', "");
        check(&compact)
    } else {
        check(raw)
    }
}

fn has_rust_cfg_test_attr<'a, 't>(node: Node<'t>, ctx: &ExtractCtx<'a, 't>) -> bool {
    let k_attr = ctx.ids.k_attribute_item;
    let k_lc = ctx.ids.k_line_comment;
    let k_bc = ctx.ids.k_block_comment;
    if let Some(prevs) = ctx.prev_siblings(node) {
        for &sib in prevs.iter().rev() {
            let sk = sib.kind_id();
            if sk == k_attr {
                if attr_text_is_cfg_test(ctx.text(sib)) {
                    return true;
                }
            } else if sk != k_lc && sk != k_bc {
                break;
            }
        }
        return false;
    }
    let mut prev = ctx.prev_sibling_of(node);
    while let Some(sib) = prev {
        let sk = sib.kind_id();
        if sk == k_attr {
            if attr_text_is_cfg_test(ctx.text(sib)) {
                return true;
            }
            prev = sib.prev_sibling();
        } else if sk == k_lc || sk == k_bc {
            prev = sib.prev_sibling();
        } else {
            break;
        }
    }
    false
}

fn has_rust_test_attr<'a, 't>(node: Node<'t>, ctx: &ExtractCtx<'a, 't>) -> bool {
    if ctx.language != Language::Rust {
        return false;
    }
    let k_attr = ctx.ids.k_attribute_item;
    let k_lc = ctx.ids.k_line_comment;
    let k_bc = ctx.ids.k_block_comment;
    if let Some(prevs) = ctx.prev_siblings(node) {
        for &sib in prevs.iter().rev() {
            let sk = sib.kind_id();
            if sk == k_attr {
                if attr_text_is_test(ctx.text(sib)) {
                    return true;
                }
            } else if sk != k_lc && sk != k_bc {
                break;
            }
        }
        return false;
    }
    let mut prev = ctx.prev_sibling_of(node);
    while let Some(sib) = prev {
        let sk = sib.kind_id();
        if sk == k_attr {
            if attr_text_is_test(ctx.text(sib)) {
                return true;
            }
            prev = sib.prev_sibling();
        } else if sk == k_lc || sk == k_bc {
            prev = sib.prev_sibling();
        } else {
            break;
        }
    }
    false
}

fn extract_body_snippet(
    node: Node,
    kind: SymbolKind,
    start_line: usize,
    end_line: usize,
    is_test: bool,
    ctx: &ExtractCtx,
) -> String {
    let raw = ctx.text(node);
    if raw.is_empty() {
        return String::new();
    }
    let line_span = end_line.saturating_sub(start_line) + 1;
    let is_large_container = matches!(
        kind,
        SymbolKind::Class | SymbolKind::Interface | SymbolKind::Trait
    ) && line_span > 45;
    let max_chars = if is_test {
        320
    } else if is_large_container {
        // Only index class header + field declarations so we don't duplicate method bodies
        900
    } else {
        4500
    };
    collapse_and_truncate(raw, 900, max_chars)
}

fn make_sym<'a, 't>(
    name: &str,
    kind: SymbolKind,
    start_line: usize,
    end_line: usize,
    exported: bool,
    supertypes: Vec<String>,
    node: Node<'t>,
    ctx: &ExtractCtx<'a, 't>,
) -> ParsedSymbol {
    let sym_is_test = ctx.file_is_test || ctx.in_test_depth > 0 || has_rust_test_attr(node, ctx);
    let body_snippet = extract_body_snippet(node, kind, start_line, end_line, sym_is_test, ctx);
    let signature = ctx.extract_signature(node);
    ParsedSymbol {
        name: name.to_string(),
        qualified_name: ctx.qualify(name),
        kind,
        start_line,
        end_line,
        long_header: ctx.long_header(node, kind, &signature),
        signature,
        doc: ctx.doc_above(start_line),
        body_snippet,
        exported,
        is_test: sym_is_test,
        supertypes,
    }
}

/// Fast symbol constructor for `@nested` JS/TS functions: skips `extract_body_snippet`
/// (nested symbols are never indexed in FTS) and avoids unnecessary `ctx.qualify` work.
fn make_sym_nested<'a, 't>(
    name: &str,
    kind: SymbolKind,
    start_line: usize,
    end_line: usize,
    node: Node<'t>,
    ctx: &ExtractCtx<'a, 't>,
) -> ParsedSymbol {
    let sym_is_test = ctx.file_is_test || ctx.in_test_depth > 0;
    let signature = ctx.extract_signature(node);
    ParsedSymbol {
        name: name.to_string(),
        qualified_name: String::new(),
        kind,
        start_line,
        end_line,
        long_header: ctx.long_header(node, kind, &signature),
        signature,
        doc: ctx.doc_above(start_line),
        body_snippet: String::new(),
        exported: false,
        is_test: sym_is_test,
        supertypes: Vec::new(),
    }
}

/// The function starts where its body does. Its doc comment is above the first header.
fn note_overloads(sym: &mut ParsedSymbol, start_line: usize) {
    let headers = start_line - sym.start_line;
    if headers > 0 {
        sym.start_line = start_line;
        sym.signature.insert_str(0, &format!("{}{headers} ", crate::model::OVERLOADS));
    }
}

fn ts_overload_group_start_line<'a, 't>(
    anchor: Node<'t>,
    name: &str,
    sig_kind: &str,
    impl_start_line: usize,
    ctx: &ExtractCtx<'a, 't>,
) -> usize {
    let mut start = impl_start_line;
    let k_comment = ctx.ids.k_comment;
    let k_export = ctx.ids.k_export_statement;
    let k_fn_sig = ctx.ids.k_function_signature;
    let check_sib = |sib: Node<'t>, start: &mut usize| -> bool {
        if sib.kind_id() == k_comment {
            return true;
        }
        let sk = ctx.kind_of(sib);
        let sig_node = if sk == sig_kind {
            Some(sib)
        } else if sib.kind_id() == k_export && sig_kind == "function_signature" {
            ctx.field(sib, ctx.ids.f_declaration)
                .filter(|d| d.kind_id() == k_fn_sig)
                .or_else(|| {
                    let mut c = sib.walk();
                    let found = sib
                        .named_children(&mut c)
                        .find(|ch| ch.kind_id() == k_fn_sig);
                    found
                })
        } else {
            None
        };
        if let Some(sn) = sig_node {
            let sig_name = ctx
                .field(sn, ctx.ids.f_name)
                .map(|n| ctx.text(n).trim())
                .unwrap_or("");
            if sig_name == name {
                *start = (*start).min(sib.start_position().row + 1);
                return true;
            }
        }
        false
    };
    if let Some(prevs) = ctx.prev_siblings(anchor) {
        for &sib in prevs.iter().rev() {
            if !sib.is_named() {
                continue;
            }
            if !check_sib(sib, &mut start) {
                break;
            }
        }
        return start;
    }
    let mut prev = ctx.prev_named_sibling_of(anchor);
    while let Some(sib) = prev {
        if check_sib(sib, &mut start) {
            prev = sib.prev_named_sibling();
        } else {
            break;
        }
    }
    start
}

fn collect_ts_returned_idents(
    node: Node,
    ctx: &ExtractCtx,
    depth: usize,
    out: &mut Vec<String>,
) {
    if depth >= 6 {
        return;
    }
    match ctx.kind_of(node) {
        "identifier" | "shorthand_property_identifier" => {
            let name = ctx.text(node).trim();
            if is_ident(name) {
                out.push(name.to_string());
            }
        }
        "parenthesized_expression"
        | "as_expression"
        | "satisfies_expression"
        | "type_assertion"
        | "non_null_expression" => {
            if let Some(inner) = node.named_child(0) {
                collect_ts_returned_idents(inner, ctx, depth + 1, out);
            }
        }
        "object" | "array" => {
            let mut c = node.walk();
            for ch in node.named_children(&mut c) {
                collect_ts_returned_idents(ch, ctx, depth + 1, out);
            }
        }
        "pair" => {
            if let Some(val) = node.child_by_field_id(ctx.ids.f_value) {
                collect_ts_returned_idents(val, ctx, depth + 1, out);
            }
        }
        "ternary_expression" => {
            if let Some(cons) = node.child_by_field_id(ctx.ids.f_consequence) {
                collect_ts_returned_idents(cons, ctx, depth + 1, out);
            }
            if let Some(alt) = node.child_by_field_id(ctx.ids.f_alternative) {
                collect_ts_returned_idents(alt, ctx, depth + 1, out);
            }
        }
        "binary_expression" => {
            if let Some(l) = node.child_by_field_id(ctx.ids.f_left) {
                collect_ts_returned_idents(l, ctx, depth + 1, out);
            }
            if let Some(r) = node.child_by_field_id(ctx.ids.f_right) {
                collect_ts_returned_idents(r, ctx, depth + 1, out);
            }
        }
        "call_expression" => {
            let Some(callee) = node.child_by_field_id(ctx.ids.f_function) else {
                return;
            };
            let callee_txt = ctx.text(callee).trim();
            let Some(args) = node.child_by_field_id(ctx.ids.f_arguments) else {
                return;
            };
            if matches!(callee_txt, "useMemo" | "React.useMemo") {
                if let Some(first_arg) = args.named_child(0) {
                    let cb = ts_unwrap_parens(first_arg);
                    if matches!(ctx.kind_of(cb), "arrow_function" | "function_expression") {
                        if let Some(body) = cb.child_by_field_id(ctx.ids.f_body) {
                            if ctx.kind_of(body) == "statement_block" {
                                let mut bc = body.walk();
                                for stmt in body.named_children(&mut bc) {
                                    if ctx.kind_of(stmt) == "return_statement" {
                                        let mut rc = stmt.walk();
                                        for rch in stmt.named_children(&mut rc) {
                                            collect_ts_returned_idents(rch, ctx, depth + 1, out);
                                        }
                                    }
                                }
                            } else {
                                collect_ts_returned_idents(body, ctx, depth + 1, out);
                            }
                        }
                    }
                }
            } else if matches!(callee_txt, "Object.freeze" | "Object.seal" | "Object.assign") {
                let mut ac = args.walk();
                for arg in args.named_children(&mut ac) {
                    collect_ts_returned_idents(arg, ctx, depth + 1, out);
                }
            }
        }
        _ => {}
    }
}

fn ts_unwrap_parens<'a>(mut node: Node<'a>) -> Node<'a> {
    while node.kind() == "parenthesized_expression" {
        let Some(inner) = node.named_child(0) else {
            break;
        };
        node = inner;
    }
    node
}

/// JS: a second local function `app::run`, which starts on line 20, is `app::run#L20`.
fn js_local_qname(qname: String, line: usize, ctx: &ExtractCtx) -> String {
    let is_second = ctx.local_fn_lines.get(&qname).is_some_and(|first| *first != line);
    if is_second { format!("{qname}#L{line}") } else { qname }
}

fn ts_nested_fn_info<'a, 't>(node: Node<'t>, ctx: &ExtractCtx<'a, 't>) -> Option<(&'a str, String)> {
    if !matches!(
        ctx.language,
        Language::TypeScript | Language::Tsx | Language::JavaScript
    ) || ctx.active_fn_stack.is_empty()
    {
        return None;
    }
    let owner = ctx.active_fn_stack.last()?;
    let qname_of = |name: &str| js_local_qname(format!("{owner}::{name}"), node.start_position().row + 1, ctx);
    match ctx.kind_of(node) {
        "function_declaration" | "generator_function_declaration" => {
            let name = node.child_by_field_id(ctx.ids.f_name).map(|n| ctx.text(n).trim())?;
            if !is_ident(name) {
                return None;
            }
            Some((name, qname_of(name)))
        }
        "variable_declarator" => {
            let name_node = node.child_by_field_id(ctx.ids.f_name)?;
            if ctx.kind_of(name_node) != "identifier" {
                return None;
            }
            let name = ctx.text(name_node).trim();
            if !is_ident(name) {
                return None;
            }
            let val = ts_unwrap_parens(node.child_by_field_id(ctx.ids.f_value)?);
            let is_fn_val = match ctx.kind_of(val) {
                "arrow_function" | "function_expression" | "generator_function" => true,
                "call_expression" => {
                    let callee = val.child_by_field_id(ctx.ids.f_function)?;
                    let hook_name = match ctx.kind_of(callee) {
                        "identifier" => Some(ctx.text(callee).trim()),
                        "member_expression" => {
                            let obj = callee.child_by_field_id(ctx.ids.f_object).map(|n| ctx.text(n).trim())?;
                            let prop = callee
                                .child_by_field_id(ctx.ids.f_property)
                                .map(|n| ctx.text(n).trim())?;
                            if obj == "React" {
                                Some(prop)
                            } else {
                                None
                            }
                        }
                        _ => None,
                    };
                    let allowed = hook_name
                        .map(|h| {
                            matches!(
                                h,
                                "useCallback"
                                    | "useEvent"
                                    | "useEffectEvent"
                                    | "useEventCallback"
                                    | "useMemoizedFn"
                                    | "usePersistFn"
                                    | "useStableCallback"
                                    | "useLatestCallback"
                            )
                        })
                        .unwrap_or(false);
                    if !allowed {
                        false
                    } else if let Some(args) = val.child_by_field_id(ctx.ids.f_arguments) {
                        args.named_child(0)
                            .map(|a| {
                                matches!(
                                    ts_unwrap_parens(a).kind(),
                                    "arrow_function" | "function_expression" | "generator_function"
                                )
                            })
                            .unwrap_or(false)
                    } else {
                        false
                    }
                }
                _ => false,
            };
            if is_fn_val {
                Some((name, qname_of(name)))
            } else {
                None
            }
        }
        _ => None,
    }
}

fn ts_is_component_wrapper_call(val: Node, ctx: &ExtractCtx, depth: usize) -> bool {
    if depth >= 2 {
        return false;
    }
    let val = ts_unwrap_parens(val);
    if ctx.kind_of(val) != "call_expression" {
        return false;
    }
    let Some(callee) = val.child_by_field_id(ctx.ids.f_function) else {
        return false;
    };
    let wrapper_name = match ctx.kind_of(callee) {
        "identifier" => Some(ctx.text(callee).trim()),
        "member_expression" => {
            let obj = callee
                .child_by_field_id(ctx.ids.f_object)
                .map(|n| ctx.text(n).trim())
                .unwrap_or("");
            let prop = callee
                .child_by_field_id(ctx.ids.f_property)
                .map(|n| ctx.text(n).trim())
                .unwrap_or("");
            if is_ident(obj) {
                Some(prop)
            } else {
                None
            }
        }
        _ => None,
    };
    if !matches!(wrapper_name, Some("memo" | "forwardRef" | "observer")) {
        return false;
    }
    let Some(args) = val.child_by_field_id(ctx.ids.f_arguments) else {
        return false;
    };
    let Some(first_arg) = args.named_child(0) else {
        return false;
    };
    let arg = ts_unwrap_parens(first_arg);
    if matches!(ctx.kind_of(arg), "arrow_function" | "function_expression") {
        true
    } else {
        ts_is_component_wrapper_call(arg, ctx, depth + 1)
    }
}

/// The `type` whose members an object type has: `Hooks` for the braces of `type Hooks = Base & { load(): void }`.
fn ts_type_declared_by<'t>(object: Node<'t>, ctx: &ExtractCtx<'_, 't>) -> Option<Node<'t>> {
    let mut around = ctx.parent_of(object).filter(|_| ctx.kind_of(object) == "object_type")?;
    while matches!(ctx.kind_of(around), "intersection_type" | "union_type" | "parenthesized_type") {
        around = ctx.parent_of(around)?;
    }
    (ctx.kind_of(around) == "type_alias_declaration").then_some(around)
}

/// Whether the value of a `type` has braces with the members of the type, see `ts_type_declared_by`.
fn ts_has_members(ty: Node, ctx: &ExtractCtx) -> bool {
    match ctx.kind_of(ty) {
        "object_type" => true,
        "intersection_type" | "union_type" | "parenthesized_type" => {
            let mut cursor = ty.walk();
            let has_members = ty.named_children(&mut cursor).any(|part| ts_has_members(part, ctx));
            has_members
        }
        _ => false,
    }
}

/// Whether a value of this type is only called: `(kind: string) => void`, also with `| undefined`.
fn ts_is_function_type(ty: Node, ctx: &ExtractCtx) -> bool {
    match ctx.kind_of(ty) {
        "function_type" => true,
        "type_annotation" | "parenthesized_type" => ty.named_child(0).is_some_and(|inner| ts_is_function_type(inner, ctx)),
        "union_type" => {
            let mut cursor = ty.walk();
            let parts: Vec<Node> = ty.named_children(&mut cursor).collect();
            let is_literal = |part: &Node| ctx.kind_of(*part) == "literal_type";
            parts.iter().any(|part| ts_is_function_type(*part, ctx)) && parts.iter().all(|part| is_literal(part) || ts_is_function_type(*part, ctx))
        }
        _ => false,
    }
}

fn ts_member_is_private(node: Node, name: &str, ctx: &ExtractCtx) -> bool {
    if name.starts_with('#') {
        return true;
    }
    let mut cursor = node.walk();
    for ch in node.children(&mut cursor) {
        if ctx.kind_of(ch) == "accessibility_modifier" && ctx.text(ch).trim() == "private" {
            return true;
        }
        if ctx.text(ch).trim() == "private" {
            return true;
        }
    }
    false
}

/// The class in `Reply.prototype` and `lib.Reply.prototype`, and in `proto` after `var proto = Reply.prototype`.
fn js_prototype_of<'a>(node: Node, ctx: &ExtractCtx<'a, '_>) -> Option<&'a str> {
    let text = ctx.text(node);
    match text.strip_suffix(".prototype") {
        Some(class) => class.rsplit('.').next().filter(|class| is_ident(class)),
        None => ctx.js_prototypes.get(text).copied(),
    }
}

/// The class that gets the members of an object: `Reply` for `Reply.prototype = { .. }`, `Object.assign(Reply.prototype, { .. })`
/// and `Object.defineProperties(Reply.prototype, { .. })`. `Reply::type` for `Object.defineProperty(Reply.prototype, 'type', { .. })`.
fn js_prototype_object(node: Node, kind: &str, ctx: &ExtractCtx) -> Option<String> {
    if !ctx.language.is_js() || !ctx.active_fn_stack.is_empty() {
        return None;
    }
    let (of, member, object) = match kind {
        "assignment_expression" => (node.child_by_field_id(ctx.ids.f_left)?, None, node.child_by_field_id(ctx.ids.f_right)?),
        "call_expression" => {
            let called = node.child_by_field_id(ctx.ids.f_function).map(|called| ctx.text(called)).filter(|called| called.starts_with("Object."))?;
            let arguments = node.child_by_field_id(ctx.ids.f_arguments)?;
            match called {
                "Object.assign" | "Object.defineProperties" => (arguments.named_child(0)?, None, arguments.named_child(1)?),
                "Object.defineProperty" => {
                    let member = ctx.text(arguments.named_child(1)?).trim_matches(['\'', '"', '`']);
                    (arguments.named_child(0)?, Some(member).filter(|member| is_ident(member)), arguments.named_child(2)?)
                }
                _ => return None,
            }
        }
        _ => return None,
    };
    let class = js_prototype_of(of, ctx).filter(|_| object.kind_id() == ctx.ids.k_object)?;
    Some(member.map_or_else(|| class.to_string(), |member| format!("{class}::{member}")))
}

/// The name of a function in the JS object `object` in another function: `app::routes::get` for `const routes = { get () {} }`
/// in `app`, and `app::get` in an object without a name.
fn js_member_qname(object: Node, name: &str, ctx: &ExtractCtx) -> String {
    let mut parts: Vec<&str> = ctx.active_fn_stack.last().map(|function| function.as_str()).into_iter().collect();
    if let Some(holder) = js_holder(object, ctx) {
        let label = match ctx.kind_of(holder) {
            "variable_declarator" | "public_field_definition" | "field_definition" => holder.child_by_field_id(ctx.ids.f_name),
            "pair" => holder.child_by_field_id(ctx.ids.f_key),
            _ => None,
        };
        parts.extend(label.map(|n| ctx.text(n).trim()).filter(|label| is_ident(label)));
    }
    parts.push(name);
    parts.join("::")
}

/// `( .. )`, `.. as App` and `.. satisfies App` give the value in them.
fn is_js_wrapper(node: Node, ctx: &ExtractCtx) -> bool {
    matches!(ctx.kind_of(node), "parenthesized_expression" | "as_expression" | "satisfies_expression")
}

/// The object that `{ .. }` and `({ .. } as App)` give.
fn js_object_in<'t>(mut value: Node<'t>, ctx: &ExtractCtx) -> Option<Node<'t>> {
    while is_js_wrapper(value, ctx) {
        value = value.named_child(0)?;
    }
    (value.kind_id() == ctx.ids.k_object).then_some(value)
}

/// What gets a JS value: `app = ..` for the braces of `const app = { .. } as App`.
fn js_holder<'t>(value: Node<'t>, ctx: &ExtractCtx<'_, 't>) -> Option<Node<'t>> {
    let mut holder = ctx.parent_of(value)?;
    while is_js_wrapper(holder, ctx) {
        holder = ctx.parent_of(holder)?;
    }
    Some(holder)
}

/// Whether a function gives the JS object: `return { .. }`, `() => ({ .. })` and
/// `const app = { .. }` with a `return app` behind it.
fn is_js_object_of_function(object: Node, ctx: &ExtractCtx) -> bool {
    let Some(holder) = js_holder(object, ctx) else { return false };
    if ctx.kind_of(holder) != "variable_declarator" {
        return matches!(ctx.kind_of(holder), "return_statement" | "arrow_function");
    }
    let name = holder.child_by_field_id(ctx.ids.f_name).map(|name| ctx.text(name).trim());
    let block = ctx.parent_of(holder).and_then(|declaration| ctx.parent_of(declaration));
    let (Some(name), Some(block)) = (name, block) else { return false };
    if ctx.js_given.borrow().0 != block.id() {
        let mut given = Vec::new();
        let mut cursor = block.walk();
        for part in block.named_children(&mut cursor).filter(|part| ctx.kind_of(*part) == "return_statement") {
            part.named_child(0).into_iter().for_each(|value| collect_ts_returned_idents(value, ctx, 0, &mut given));
        }
        // `if (isDone) { return app }`
        let text = ctx.text(block);
        for (at, _) in text.match_indices("return ") {
            let value = text[at + "return ".len()..].trim_start();
            let end = value.find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '$'))).unwrap_or(value.len());
            let (name, rest) = value.split_at(end);
            if is_ident(name) && rest.trim_start_matches([' ', '\t']).starts_with([';', '}', '\n', '\r']) {
                given.push(name.to_string());
            }
        }
        *ctx.js_given.borrow_mut() = (block.id(), given);
    }
    let given = ctx.js_given.borrow();
    given.1.iter().any(|given| given == name)
}

/// In front of the name of the JS object that a variable holds.
pub(crate) const JS_OBJECT: &str = "@obj:";

/// The same with the declared type of the variable: `@obj=Control:fake` for `const fake: Control = { .. }`.
pub(crate) const TS_OBJECT: &str = "@obj=";

/// In front of the name of a member that a TypeScript object has for a declared type, with this type: `useValue` and
/// `OverrideBy` for `const by: OverrideBy = { useValue () {} }`. The owner is the function.
pub(crate) const TS_MEMBER_OF: &str = "@of:";

/// In front of this type in a test that exports nothing: only the calls of the file can have the object.
pub(crate) const TS_ONLY_HERE: char = '!';

/// A function that an object with a declared type names: `cancel` in `{ cancel }`, `cleanUp` in `{ cancel: cleanUp }` and
/// `stop` in `{ cancel: this.stop }` and `{ cancel: this.stop.bind(this) }`.
struct TsMember<'a> {
    /// The function around the object, or the class whose field holds it.
    scope: Option<String>,
    function: &'a str,
    /// It is one of `this`.
    is_method: bool,
    name: &'a str,
    of: String,
}

/// TypeScript: the type that an object has by a declaration: `App` in `const app: App = { .. }` and `{ .. } as App`, and for
/// an object that a function with the result `App` or `Promise<App>` returns. Or the one it has to fit: `{ .. } satisfies App`.
fn ts_object_type(object: Node, or_fits: bool, ctx: &ExtractCtx) -> Option<String> {
    if !matches!(ctx.language, Language::TypeScript | Language::Tsx) || ctx.kind_of(object) != "object" {
        return None;
    }
    let (mut holder, mut ty) = (ctx.parent_of(object)?, None);
    while is_js_wrapper(holder, ctx) {
        ty = holder.named_child(1).filter(|_| or_fits || ctx.kind_of(holder) != "satisfies_expression").or(ty);
        holder = ctx.parent_of(holder)?;
    }
    let declared = match ctx.kind_of(holder) {
        "variable_declarator" | "public_field_definition" => holder.child_by_field_id(ctx.ids.f_type),
        "arrow_function" => holder.child_by_field_name("return_type"),
        "return_statement" => {
            let mut around = ctx.parent_of(holder)?;
            while !matches!(ctx.kind_of(around), "function_declaration" | "function_expression" | "arrow_function" | "method_definition") {
                around = ctx.parent_of(around)?;
            }
            around.child_by_field_name("return_type")
        }
        _ => None,
    };
    // `const app: App = {} as any`
    let ty = clean_type_name(ctx.text(declared.or(ty)?));
    is_ident(&ty).then_some(ty)
}

/// Not `any` or `unknown`.
fn is_type_name(ty: &str) -> bool {
    ty.starts_with(|c: char| c.is_ascii_uppercase())
}

/// Keeps the functions that a TypeScript object names, when its type is declared.
fn note_ts_members<'a>(object: Node, ctx: &mut ExtractCtx<'a, '_>) {
    let Some(of) = ts_object_type(object, true, ctx).filter(|ty| is_type_name(ty)) else { return };
    let mut cursor = object.walk();
    for part in object.named_children(&mut cursor) {
        let (name, function) = match ctx.kind_of(part) {
            "shorthand_property_identifier" => (ctx.text(part), ctx.text(part)),
            "pair" => {
                let [Some(key), Some(value)] = [ctx.ids.f_key, ctx.ids.f_value].map(|field| part.child_by_field_id(field)) else { continue };
                (ctx.text(key), ctx.text(value))
            }
            _ => continue,
        };
        let method = function.strip_prefix("this.").map(|method| method.strip_suffix(".bind(this)").unwrap_or(method));
        let function = method.unwrap_or(function);
        if is_ident(name) && is_ident(function) {
            let around = ctx.active_fn_stack.last().cloned().or_else(|| (!ctx.scope_stack.is_empty()).then(|| ctx.scope_stack.join("::")));
            ctx.ts_members.push(TsMember { scope: around, function, is_method: method.is_some(), name, of: of.clone() });
        }
    }
}

/// `cancel` in the function `start` is `start::cancel`, else that of a function around `start`, else that of the file.
fn add_ts_members(members: Vec<TsMember>, symbols: &[ParsedSymbol], field_types: &mut Vec<(String, String, String)>) {
    let functions = symbols.iter().filter(|s| matches!(s.kind, SymbolKind::Function | SymbolKind::Method));
    let functions: FastSet<(&str, bool)> = functions.map(|s| (s.qualified_name.as_str(), s.kind == SymbolKind::Method)).collect();
    for TsMember { scope, function, is_method, name, of } in members {
        let around = std::iter::successors(scope.as_deref(), |scope| Some(scope.rsplit_once_cc()?.0));
        let mut names = around.map(|scope| format!("{scope}::{function}")).chain([function.to_string()]);
        if let Some(found) = names.find(|name| functions.contains(&(name.as_str(), is_method))) {
            field_types.push((found, format!("{TS_MEMBER_OF}{name}"), of));
        }
    }
}

/// Whether nothing but the engine calls the method `name` of the JS object: `get` in
/// `Object.defineProperty(app, 'port', { get () { .. } })` and in `Object.defineProperties(app, { port: { get () { .. } } })`,
/// and all of `new Proxy(app, { has () { .. } })`.
fn is_called_by_js_engine(name: &str, object: Node, ctx: &ExtractCtx) -> bool {
    matches!(name, "get" | "set") && is_js_descriptor(object, ctx) || js_taker(object, ctx) == Some(("Proxy", false))
}

/// What is called with the JS object, and whether the object is one of several in an argument.
fn js_taker<'a>(object: Node, ctx: &ExtractCtx<'a, '_>) -> Option<(&'a str, bool)> {
    let mut around = ctx.parent_of(object)?;
    let is_one_of_many = ctx.kind_of(around) == "pair";
    if is_one_of_many {
        around = ctx.parent_of(around).and_then(|all| ctx.parent_of(all))?;
    }
    let call = Some(around).filter(|node| ctx.kind_of(*node) == "arguments").and_then(|node| ctx.parent_of(node))?;
    let called = call.child_by_field_id(ctx.ids.f_function).or_else(|| call.child_by_field_name("constructor"))?;
    Some((ctx.text(called), is_one_of_many))
}

/// Whether the JS object says what a member is: `{ get () { .. } }` in both examples above.
fn is_js_descriptor(object: Node, ctx: &ExtractCtx) -> bool {
    matches!(
        js_taker(object, ctx),
        Some(("Object.defineProperties" | "Object.create", true) | ("Object.defineProperty" | "Reflect.defineProperty", false))
    )
}

/// The member that a function is: `accepts` in `Object.defineProperties(Request.prototype, { accepts: { value: function () {} } })`.
fn js_described_member(function: Node, key: &str, ctx: &ExtractCtx) -> Option<ParsedSymbol> {
    let object = ctx.parent_of(function).filter(|_| key == "value" && ctx.active_fn_stack.is_empty())?;
    let member = ctx.scope_stack.last().filter(|_| is_js_descriptor(object, ctx))?;
    let start = ctx.parent_of(object).filter(|holder| ctx.kind_of(*holder) == "pair").unwrap_or(function);
    let (from, to) = (start.start_position().row + 1, function.end_position().row + 1);
    let name = member.rsplit_cc().next().unwrap_or(member);
    let mut sym = make_sym(name, SymbolKind::Method, from, to, true, Vec::new(), function, ctx);
    sym.qualified_name = ctx.scope_stack.join("::");
    Some(sym)
}

fn ts_method_accessor_prefix(node: Node, name_node: Node, ctx: &ExtractCtx) -> Option<&'static str> {
    let name_start = name_node.start_byte();
    let mut cursor = node.walk();
    for ch in node.children(&mut cursor) {
        if ch.id() == name_node.id() || ch.start_byte() >= name_start {
            break;
        }
        match ctx.text(ch).trim() {
            "get" => return Some("@property "),
            "set" => return Some("@setter "),
            _ => {}
        }
    }
    None
}

fn strip_angle_generics(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut depth = 0usize;
    for ch in raw.chars() {
        match ch {
            '<' => depth += 1,
            '>' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    out
}

/// The class named after `extends` in the class enclosing `node` (`Base` for
/// `class A extends ns.Base<T> implements I`); `None` for a mixin call or no `extends`.
fn js_parent_class(node: Node, ctx: &ExtractCtx) -> Option<String> {
    let mut cur = node.parent();
    while let Some(n) = cur {
        if matches!(
            ctx.kind_of(n),
            "class_declaration" | "class" | "abstract_class_declaration"
        ) {
            let mut cursor = n.walk();
            let heritage = n
                .children(&mut cursor)
                .find(|ch| ctx.kind_of(*ch) == "class_heritage")?;
            let text = strip_angle_generics(ctx.text(heritage));
            let rest = text.trim_start().strip_prefix("extends")?;
            let target = rest.split("implements").next()?.trim();
            let leaf = target.rsplit('.').next()?.trim();
            return is_ident(leaf).then(|| leaf.to_string());
        }
        cur = n.parent();
    }
    None
}

fn extract_js_supertypes(node: Node, ctx: &ExtractCtx) -> Vec<String> {
    let mut out = Vec::new();
    let mut cursor = node.walk();
    for ch in node.children(&mut cursor) {
        if matches!(ctx.kind_of(ch), "class_heritage" | "extends_type_clause") {
            let cleaned = strip_angle_generics(ctx.text(ch));
            for word in cleaned
                .replace("extends", " ")
                .replace("implements", " ")
                .split(|c: char| !c.is_alphanumeric() && c != '_')
            {
                if !word.is_empty()
                    && word.chars().next().map(|c| c.is_uppercase()).unwrap_or(false)
                    && !out.iter().any(|w| w == word)
                {
                    out.push(word.to_string());
                }
            }
        }
    }
    out
}

fn extract_js_import<'a, 't>(node: Node<'t>, ctx: &mut ExtractCtx<'a, 't>) {
    let line = node.start_position().row + 1;
    let is_reexport = node.kind_id() == ctx.ids.k_export_statement;
    let txt = ctx.text(node);

    let source_node = match ctx.field(node, ctx.ids.f_source) {
        Some(n) => n,
        None => {
            // Local re-export without `from`: `export { Foo, Bar as Baz };` and `export default Foo;`
            if is_reexport {
                if let (Some(l), Some(r)) = (txt.find('{'), txt.find('}')) {
                    if r > l && !txt[..l].contains("default") {
                        for part in txt[l + 1..r].split(',') {
                            let p = part.trim().trim_start_lit("type ").trim();
                            if let Some(orig) = p.split_whitespace().next() {
                                if is_ident(orig) {
                                    ctx.local_reexports.insert(orig);
                                }
                            }
                        }
                    }
                }
                let trimmed = txt.trim_start();
                // `export = eqFn;` (TS export assignment) exports that declaration.
                if trimmed
                    .strip_prefix("export")
                    .is_some_and(|rest| rest.trim_start().starts_with('='))
                {
                    if let Some(val) = node
                        .named_child(0)
                        .filter(|v| v.kind_id() == ctx.ids.k_identifier)
                    {
                        let ident = ctx.text(val).trim();
                        if is_ident(ident) {
                            ctx.local_reexports.insert(ident);
                        }
                    }
                }
                if trimmed.starts_with("export default ") {
                    if let Some(val) = ctx
                        .field(node, ctx.ids.f_value)
                        .map(|v| unwrap_component_wrappers(v, ctx))
                    {
                        if val.kind_id() == ctx.ids.k_identifier {
                            let def_ident = ctx.text(val).trim();
                            if is_ident(def_ident) {
                                ctx.local_reexports.insert(def_ident);
                                ctx.local_bindings.push((
                                    "@default_export".to_string(),
                                    "default".to_string(),
                                    def_ident.to_string(),
                                ));
                            }
                        }
                    } else if let Some(decl) = ctx.field(node, ctx.ids.f_declaration) {
                        if let Some(name_node) = decl.child_by_field_id(ctx.ids.f_name) {
                            let def_ident = ctx.text(name_node).trim();
                            if is_ident(def_ident) {
                                ctx.local_bindings.push((
                                    "@default_export".to_string(),
                                    "default".to_string(),
                                    def_ident.to_string(),
                                ));
                            }
                        }
                    }
                }
            }
            return;
        }
    };
    let raw_module = ctx
        .text(source_node)
        .trim_matches(|c| c == '"' || c == '\'' || c == '`')
        .to_string();
    if raw_module.is_empty() {
        return;
    }

    let stmt_head = txt
        .trim_start()
        .strip_prefix("import")
        .or_else(|| txt.trim_start().strip_prefix("export"))
        .unwrap_or("")
        .trim_start();
    let is_stmt_type_only = stmt_head.starts_with("type ")
        || stmt_head.starts_with("type{")
        || stmt_head.starts_with("type*");
    let fmt_mod = |type_only: bool| -> String {
        if type_only {
            format!("@type_only:{}", raw_module)
        } else {
            raw_module.clone()
        }
    };

    let mut found_specific = false;

    // Parse `{ Foo, Bar as Baz, type Qux }` specifiers
    if let (Some(l), Some(r)) = (txt.find('{'), txt.find('}')) {
        if r > l {
            for part in txt[l + 1..r].split(',') {
                let p_raw = part.trim();
                let is_spec_type_only = is_stmt_type_only || p_raw.starts_with("type ");
                let p = p_raw.strip_prefix("type ").unwrap_or(p_raw).trim();
                if p.is_empty() {
                    continue;
                }
                let mut split = p.split_whitespace();
                let orig = split.next().unwrap_or("");
                let alias = if split.next() == Some("as") {
                    split.next().map(|s| s.to_string())
                } else {
                    None
                };
                if !orig.is_empty() {
                    let imp_name = if is_reexport {
                        format!("__reexport__:{}", orig)
                    } else {
                        orig.to_string()
                    };
                    ctx.imports.push(ParsedImport {
                        raw_module: fmt_mod(is_spec_type_only),
                        imported_name: Some(imp_name),
                        alias,
                        line,
                    });
                    found_specific = true;
                }
            }
        }
    }

    // Parse default / namespace / wildcard import or re-export
    if let Some(from_idx) = txt.find(" from ") {
        let head = txt[..from_idx]
            .trim_start_lit("import")
            .trim_start_lit("export")
            .trim()
            .trim_start_lit("type ")
            .trim();
        if let Some(as_idx) = head.find("* as ") {
            let alias = head[as_idx + 5..].trim().trim_end_matches(',').trim();
            if !alias.is_empty() {
                ctx.imports.push(ParsedImport {
                    raw_module: fmt_mod(is_stmt_type_only),
                    imported_name: Some(if is_reexport {
                        "__reexport__*".to_string()
                    } else {
                        "*".to_string()
                    }),
                    alias: Some(alias.to_string()),
                    line,
                });
                found_specific = true;
            }
        } else if is_reexport && head == "*" {
            ctx.imports.push(ParsedImport {
                raw_module: fmt_mod(is_stmt_type_only),
                imported_name: Some("__reexport__*".to_string()),
                alias: None,
                line,
            });
            found_specific = true;
        } else if !head.starts_with('{') && !head.is_empty() {
            let def_name = head.split(',').next().unwrap_or("").trim();
            if !def_name.is_empty()
                && def_name
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '_' || c == '$')
            {
                ctx.imports.push(ParsedImport {
                    raw_module: fmt_mod(is_stmt_type_only),
                    imported_name: Some("default".to_string()),
                    alias: Some(def_name.to_string()),
                    line,
                });
                found_specific = true;
            }
        }
    }

    if !found_specific {
        ctx.imports.push(ParsedImport {
            raw_module: fmt_mod(is_stmt_type_only),
            imported_name: if is_reexport {
                Some("__reexport__*".to_string())
            } else {
                None
            },
            alias: None,
            line,
        });
    }
}

fn extract_py_import(node: Node, ctx: &mut ExtractCtx) {
    let line = node.start_position().row + 1;
    let in_module_getattr = ctx
        .active_fn_stack
        .last()
        .map(|f| f == "__getattr__")
        .unwrap_or(false);
    let mod_prefix = if ctx.in_type_checking_depth > 0 || in_module_getattr {
        "@type_only:"
    } else if !ctx.active_fn_stack.is_empty() {
        "@lazy:"
    } else {
        ""
    };

    match ctx.kind_of(node) {
        "import_from_statement" => {
            let Some(mod_node) = node.child_by_field_id(ctx.ids.f_module_name) else {
                return;
            };
            let mod_clean: String = ctx
                .text(mod_node)
                .chars()
                .filter(|c| !c.is_whitespace() && *c != '\\')
                .collect();
            if mod_clean.is_empty() {
                return;
            }
            let raw_module = format!("{}{}", mod_prefix, mod_clean);

            let mut cursor = node.walk();
            for ch in node.named_children(&mut cursor) {
                if ch.id() == mod_node.id() {
                    continue;
                }
                match ctx.kind_of(ch) {
                    "wildcard_import" => {
                        ctx.imports.push(ParsedImport {
                            raw_module: raw_module.clone(),
                            imported_name: Some("*".to_string()),
                            alias: None,
                            line,
                        });
                    }
                    "dotted_name" | "identifier" => {
                        let name = ctx.text(ch).trim();
                        if !name.is_empty() {
                            let eff_imported = if in_module_getattr && name != "*" {
                                format!("__reexport__:{}", name)
                            } else {
                                name.to_string()
                            };
                            ctx.imports.push(ParsedImport {
                                raw_module: raw_module.clone(),
                                imported_name: Some(eff_imported),
                                alias: None,
                                line,
                            });
                        }
                    }
                    "aliased_import" => {
                        let name = ch
                            .child_by_field_id(ctx.ids.f_name)
                            .map(|n| ctx.text(n).trim())
                            .unwrap_or("");
                        let alias = ch
                            .child_by_field_id(ctx.ids.f_alias)
                            .map(|n| ctx.text(n).trim().to_string())
                            .filter(|s| !s.is_empty());
                        if !name.is_empty() {
                            let eff_imported = if in_module_getattr && name != "*" {
                                format!("__reexport__:{}", name)
                            } else {
                                name.to_string()
                            };
                            ctx.imports.push(ParsedImport {
                                raw_module: raw_module.clone(),
                                imported_name: Some(eff_imported),
                                alias,
                                line,
                            });
                        }
                    }
                    _ => {}
                }
            }
        }
        "import_statement" => {
            let mut cursor = node.walk();
            for ch in node.named_children(&mut cursor) {
                match ctx.kind_of(ch) {
                    "dotted_name" | "identifier" => {
                        let module = ctx.text(ch).trim();
                        if !module.is_empty() {
                            ctx.imports.push(ParsedImport {
                                raw_module: format!("{}{}", mod_prefix, module),
                                imported_name: None,
                                alias: None,
                                line,
                            });
                        }
                    }
                    "aliased_import" => {
                        let module = ch
                            .child_by_field_id(ctx.ids.f_name)
                            .map(|n| ctx.text(n).trim())
                            .unwrap_or("");
                        let alias = ch
                            .child_by_field_id(ctx.ids.f_alias)
                            .map(|n| ctx.text(n).trim().to_string())
                            .filter(|s| !s.is_empty());
                        if !module.is_empty() {
                            ctx.imports.push(ParsedImport {
                                raw_module: format!("{}{}", mod_prefix, module),
                                imported_name: None,
                                alias,
                                line,
                            });
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

fn extract_rust_use(node: Node, ctx: &mut ExtractCtx) {
    let line = node.start_position().row + 1;
    let raw = ctx.text(node).trim();
    let mut rest = raw;
    let mut is_pub_reexport = false;
    if let Some(after_pub) = rest.strip_prefix("pub") {
        let after_pub_t = after_pub.trim_start();
        if let Some(after_paren) = after_pub_t.strip_prefix('(') {
            if let Some(close_idx) = after_paren.find(')') {
                is_pub_reexport = true;
                rest = after_paren[close_idx + 1..].trim_start();
            }
        } else if after_pub
            .chars()
            .next()
            .map(|c| c.is_ascii_whitespace())
            .unwrap_or(false)
        {
            is_pub_reexport = true;
            rest = after_pub_t;
        }
    }
    let txt = rest
        .strip_prefix("use")
        .unwrap_or(rest)
        .trim()
        .trim_end_matches(';')
        .trim();
    if txt.is_empty() {
        return;
    }

    // Strip `//` line comments and `/* ... */` block comments inside multi-line `use` trees
    // so grouped imports like `use crate::spaces::{ BAR_WIDTH, // comment\n saved };` parse cleanly!
    let mut cleaned_txt = String::with_capacity(txt.len());
    let mut chars = txt.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '/' && chars.peek() == Some(&'/') {
            chars.next();
            for nc in chars.by_ref() {
                if nc == '\n' {
                    cleaned_txt.push(' ');
                    break;
                }
            }
        } else if c == '/' && chars.peek() == Some(&'*') {
            chars.next();
            let mut prev = '\0';
            for nc in chars.by_ref() {
                if prev == '*' && nc == '/' {
                    break;
                }
                prev = nc;
            }
            cleaned_txt.push(' ');
        } else {
            cleaned_txt.push(c);
        }
    }
    let txt = cleaned_txt.trim();
    if txt.is_empty() {
        return;
    }

    let inside = if txt.contains("super") { rust_modules_around(ctx) } else { 0 };
    let mut push_item = |raw_mod: &str, name: Option<&str>, alias: Option<String>| {
        let from_file = (inside > 0 && raw_mod.starts_with("super")).then(|| rust_path_from_file(raw_mod, inside));
        let raw_mod = from_file.as_deref().unwrap_or(raw_mod);
        ctx.imports.push(ParsedImport {
            raw_module: raw_mod.to_string(),
            imported_name: name.map(|s| s.to_string()),
            alias: alias.clone(),
            line,
        });
        if is_pub_reexport {
            if let Some(n) = name {
                let reexp = if n == "*" {
                    "__reexport__*".to_string()
                } else {
                    format!("__reexport__:{}", n)
                };
                ctx.imports.push(ParsedImport {
                    raw_module: raw_mod.to_string(),
                    imported_name: Some(reexp),
                    alias,
                    line,
                });
            }
        }
    };

    fn split_top_level_commas(s: &str) -> Vec<&str> {
        let mut out = Vec::new();
        let mut depth = 0usize;
        let mut start = 0usize;
        for (idx, ch) in s.char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => depth = depth.saturating_sub(1),
                ',' if depth == 0 => {
                    out.push(&s[start..idx]);
                    start = idx + 1;
                }
                _ => {}
            }
        }
        out.push(&s[start..]);
        out
    }

    fn join_mod_prefix(prefix: &str, seg: &str) -> String {
        let p = prefix.trim().trim_end_lit("::");
        let s = seg.trim().trim_start_lit("::").trim_end_lit("::");
        if p.is_empty() {
            s.to_string()
        } else if s.is_empty() {
            p.to_string()
        } else {
            format!("{}::{}", p, s)
        }
    }

    fn parse_rust_use_tree<F: FnMut(&str, Option<&str>, Option<String>)>(
        prefix: &str,
        expr: &str,
        push_item: &mut F,
    ) {
        let e = expr.trim();
        if e.is_empty() {
            return;
        }
        if let (Some(l), Some(r)) = (e.find('{'), e.rfind('}')) {
            if r > l {
                let head = e[..l].trim().trim_end_lit("::");
                let next_prefix = join_mod_prefix(prefix, head);
                for item in split_top_level_commas(&e[l + 1..r]) {
                    parse_rust_use_tree(&next_prefix, item, push_item);
                }
                return;
            }
        }
        let (path_part, alias) = if let Some((a, b)) = e.split_once(" as ") {
            (a.trim(), Some(b.trim().to_string()))
        } else {
            (e, None)
        };
        if path_part.is_empty() {
            return;
        }
        if path_part == "self" {
            // `use crate::spaces::saved::{self, Layout};` -> bind `saved` itself!
            if !prefix.is_empty() {
                if let Some((parent, last)) = prefix.rsplit_once_cc() {
                    push_item(parent, Some(last), alias);
                } else {
                    push_item(prefix, None, alias);
                }
            }
            return;
        }
        let full = join_mod_prefix(prefix, path_part);
        if let Some((mod_part, last)) = full.rsplit_once_cc() {
            push_item(mod_part, Some(last), alias);
        } else {
            push_item(&full, None, alias);
        }
    }

    parse_rust_use_tree("", txt, &mut push_item);
}

fn extract_go_import(node: Node, ctx: &mut ExtractCtx) {
    let line = node.start_position().row + 1;
    let path_node = match node.child_by_field_id(ctx.ids.f_path) {
        Some(n) => n,
        None => return,
    };
    let raw_module = ctx.text(path_node).trim_matches('"').to_string();
    let alias = node
        .child_by_field_id(ctx.ids.f_name)
        .map(|n| ctx.text(n).trim().to_string())
        .filter(|s| !s.is_empty() && s != "_");
    ctx.imports.push(ParsedImport {
        raw_module,
        imported_name: None,
        alias,
        line,
    });
}

fn extract_go_receiver(node: Node, ctx: &ExtractCtx) -> Option<(Option<String>, String)> {
    let recv = node.child_by_field_id(ctx.ids.f_receiver)?;
    let mut cursor = recv.walk();
    for ch in recv.named_children(&mut cursor) {
        if ctx.kind_of(ch) == "parameter_declaration" {
            let ty_node = ch.child_by_field_id(ctx.ids.f_type)?;
            let ty = bare(&written_type(ctx.text(ty_node))).to_string();
            if ty.is_empty() {
                return None;
            }
            let var = ch
                .child_by_field_id(ctx.ids.f_name)
                .map(|n| ctx.text(n).trim().to_string())
                .filter(|v| is_ident(v) && v != "_");
            return Some((var, ty));
        }
    }
    None
}

/// The name of the field for each type without a name in a Go struct or interface that can be of a library.
pub(crate) const GO_INSIDE: &str = "@inside";

/// The types without a name of their own in a struct or an interface (`written_type`): `io/Closer`, `Queryable`, `error`. Not
/// those of a constraint: `~int | ~string`.
fn go_types_inside(ty: Node, ctx: &ExtractCtx) -> Vec<String> {
    let mut cursor = ty.walk();
    let mut out: Vec<String> = Vec::new();
    let mut add = |ty: Node| {
        let ty = if ctx.text(ty) == "error" { "error".to_string() } else { written_type(ctx.text(ty)) };
        if !ty.is_empty() && !out.contains(&ty) {
            out.push(ty);
        }
    };
    for part in ty.named_children(&mut cursor) {
        if ctx.kind_of(part) == "type_elem" && part.named_child_count() == 1 {
            part.named_child(0).filter(|ty| ctx.kind_of(*ty) != "negated_type").into_iter().for_each(&mut add);
        } else if ctx.kind_of(part) == "field_declaration_list" {
            let mut cursor = part.walk();
            let fields = part.named_children(&mut cursor).filter(|field| ctx.kind_of(*field) == "field_declaration");
            let unnamed = fields.filter(|field| field.child_by_field_id(ctx.ids.f_name).is_none());
            unnamed.filter_map(|field| field.child_by_field_id(ctx.ids.f_type)).for_each(&mut add);
        }
    }
    out
}

/// `Case` for `type Case struct { .. }`. A `struct { .. }` without a name has one from its text.
fn go_struct_name(node: Node, ctx: &ExtractCtx) -> String {
    let outer = node.parent().filter(|outer| ctx.kind_of(*outer) == "type_spec");
    match outer.and_then(|outer| outer.child_by_field_id(ctx.ids.f_name)) {
        Some(name) => ctx.text(name).to_string(),
        None => anonymous_struct(ctx.text(node)),
    }
}

/// `a.b` and `a[].b` for `a.b` and `a[i].b`: a variable, or a field of one, step by step.
fn go_path(value: &str) -> Option<String> {
    let mut path = String::new();
    let mut depth = 0;
    for c in value.chars() {
        match c {
            '[' => {
                depth += 1;
                if depth == 1 {
                    path.push('[');
                }
            }
            ']' if depth == 1 => {
                depth = 0;
                path.push(']');
            }
            ']' => depth -= 1,
            _ if depth == 0 => path.push(c),
            _ => {}
        }
    }
    path.split('.').all(|step| is_ident(step.trim_end_lit("[]"))).then_some(path)
}

/// `value` with one more step: a field, a call `Get()`, an element `[]` or what comes from a channel, `<-`.
fn go_step(value: String, step: &str) -> Option<String> {
    if let Some(element) = value.strip_prefix(step).filter(|_| matches!(step, "[]" | "<-")) {
        return Some(element.to_string());
    }
    let start = if let Some(steps) = value.strip_prefix(GO_VALUE) {
        steps.to_string()
    } else if let Some(function) = value.strip_prefix("@ret:") {
        format!("{function}()")
    } else if let Some(name) = value.strip_prefix("@field:") {
        format!("?{name}")
    } else if value.starts_with('@') {
        return None;
    } else {
        value
    };
    (start.len() < 120).then(|| format!("{GO_VALUE}{start}.{step}"))
}

/// What a call of the function in `value` gives in place `at`: of `(Server,Client)`, or of one that the steps lead to.
fn go_result(value: String, at: usize) -> Option<String> {
    match value.strip_prefix('(').and_then(|types| types.strip_suffix(')')) {
        Some(types) => Some(nth(types, at).to_string()).filter(|ty| !ty.is_empty()),
        None => go_step(value, &go_call("", at)),
    }
}

/// `open()`, and `open()#1` for the `b` of `a, b := open()`.
fn go_call(function: &str, at: usize) -> String {
    if at == 0 { format!("{function}()") } else { format!("{function}()#{at}") }
}

/// The type of a value as the file writes it (`written_type`), or the steps to it (`GO_VALUE`).
fn go_value(value: Node, ctx: &ExtractCtx) -> Option<String> {
    let some = |ty: String| (!ty.is_empty()).then_some(ty);
    let named = |name: &str| {
        if matches!(name, "nil" | "true" | "false") {
            return None;
        }
        ctx.go_variable(name, value.start_position().row + 1).map_or_else(|| Some(format!("@field:{name}")), some)
    };
    match ctx.kind_of(value) {
        "identifier" => named(ctx.text(value)),
        // `groups[at[i]]`, which could be a type with a type argument.
        "type_instantiation_expression" => {
            let list = ctx.text(value.child_by_field_id(ctx.ids.f_type)?);
            let list = match list.split_once('.') {
                Some((of, field)) => go_step(named(of)?, field),
                None => named(list),
            };
            go_step(list?, "[]")
        }
        "unary_expression" if ctx.text(value).starts_with("<-") => go_step(go_value(value.child_by_field_id(ctx.ids.f_operand)?, ctx)?, "<-"),
        "unary_expression" | "slice_expression" => go_value(value.child_by_field_id(ctx.ids.f_operand)?, ctx),
        "parenthesized_expression" => go_value(value.named_child(0)?, ctx),
        "composite_literal" | "type_assertion_expression" | "type_conversion_expression" => {
            let ty = value.child_by_field_id(ctx.ids.f_type)?;
            if ctx.kind_of(value) == "type_conversion_expression" && ctx.kind_of(ty) == "generic_type" {
                // `load[Config](path)` is mostly a call.
                let function = ctx.text(ty.child_by_field_id(ctx.ids.f_type)?);
                let given = ty.child_by_field_name("type_arguments").filter(|_| function == "errors.AsType");
                return match given.and_then(|types| types.named_child(0)) {
                    Some(given) => some(written_type(ctx.text(given))),
                    None => Some(format!("@ret:{}", function.replace('.', "/"))),
                };
            }
            some(if ctx.kind_of(value) == "composite_literal" { made_type(ctx.text(ty)) } else { written_type(ctx.text(ty)) })
        }
        "index_expression" => go_step(go_value(value.child_by_field_id(ctx.ids.f_operand)?, ctx)?, "[]"),
        "selector_expression" => {
            let of = value.child_by_field_id(ctx.ids.f_operand)?;
            go_step(go_value(of, ctx)?, ctx.text(value.child_by_field_id(ctx.ids.f_field)?))
        }
        "call_expression" => go_given(value, 0, ctx),
        "func_literal" => {
            let text = ctx.text(value);
            let body = value.child_by_field_id(ctx.ids.f_body).map_or(text.len(), |body| body.start_byte() - value.start_byte());
            some(written_type(&text[..body]))
        }
        _ => None,
    }
}

/// What a call gives in place `at`, as `go_value`.
fn go_given(call: Node, at: usize, ctx: &ExtractCtx) -> Option<String> {
    let some = |ty: String| (!ty.is_empty()).then_some(ty);
    let known = |name: &str| ctx.go_variable(name, call.start_position().row + 1);
    let of_name = |name: &str| if at == 0 { format!("@ret:{name}") } else { format!("{GO_VALUE}{}", go_call(name, at)) };
    let mut function = call.child_by_field_id(ctx.ids.f_function)?;
    if ctx.kind_of(function) == "index_expression" {
        function = function.child_by_field_id(ctx.ids.f_operand)?;
    }
    let first = call.child_by_field_id(ctx.ids.f_arguments).and_then(|arguments| arguments.named_child(0));
    match ctx.kind_of(function) {
        "identifier" => match ctx.text(function) {
            "new" | "make" => some(made_type(ctx.text(first?))),
            "append" => go_value(first?, ctx),
            name => match known(name) {
                Some(ty) => go_result(some(ty)?, at),
                None => Some(of_name(name)),
            },
        },
        "selector_expression" => {
            let of = function.child_by_field_id(ctx.ids.f_operand)?;
            let name = ctx.text(function.child_by_field_id(ctx.ids.f_field)?);
            if let Some(ty) = go_list_function(call, ctx) {
                return Some(ty);
            }
            // `store.Open()`, mostly of a package: `store/Open`.
            if ctx.kind_of(of) == "identifier" && known(ctx.text(of)).is_none() {
                return Some(of_name(&format!("{}/{name}", ctx.text(of))));
            }
            go_step(go_value(of, ctx)?, &go_call(name, at))
        }
        // `(*Config)(pointer)`
        "parenthesized_expression" if function.named_child(0).is_some_and(|ty| ctx.kind_of(ty) == "unary_expression") => {
            some(written_type(ctx.text(function.named_child(0)?)))
        }
        "func_literal" | "call_expression" | "parenthesized_expression" => go_result(go_value(function, ctx)?, at),
        _ => None,
    }
}

/// The function of `slices` or `maps` that a call names, with its first argument.
fn go_list_call<'t>(call: Node<'t>, ctx: &ExtractCtx) -> Option<(String, Node<'t>)> {
    let (package, function) = ctx.text(call.child_by_field_id(ctx.ids.f_function)?).split_once('.')?;
    let is_it = |module: &str| module.strip_prefix("golang.org/x/exp/").unwrap_or(module) == package;
    let is_known = matches!(package, "slices" | "maps") && ctx.imports.iter().any(|import| is_it(&import.raw_module));
    Some((function.to_string(), call.child_by_field_id(ctx.ids.f_arguments)?.named_child(0)?)).filter(|_| is_known)
}

/// What a function of `slices` or `maps` gives that hands on a list or what is in it: `slices.Clone(routes)`.
fn go_list_function(call: Node, ctx: &ExtractCtx) -> Option<String> {
    let (function, list) = go_list_call(call, ctx)?;
    match function.as_str() {
        "All" | "Backward" | "Clip" | "Clone" | "Compact" | "CompactFunc" | "Concat" | "Delete" | "DeleteFunc" | "Grow" | "Insert"
        | "Replace" => go_value(list, ctx),
        "Collect" | "Sorted" | "SortedFunc" | "SortedStableFunc" => go_iterated(list, ctx),
        "Max" | "MaxFunc" | "Min" | "MinFunc" => go_step(go_value(list, ctx)?, "[]"),
        _ => None,
    }
}

/// The list behind an iterator of its elements: `routes` of `slices.Values(routes)`.
fn go_iterated(iterator: Node, ctx: &ExtractCtx) -> Option<String> {
    let (function, list) = go_list_call(iterator, ctx).filter(|_| ctx.kind_of(iterator) == "call_expression")?;
    (function == "Values").then(|| go_value(list, ctx)).flatten()
}

/// The value of name number `at` in `a, b := values`.
fn go_assigned(values: Node, at: usize, ctx: &ExtractCtx) -> Option<String> {
    if ctx.kind_of(values) != "expression_list" {
        return if at == 0 { go_value(values, ctx) } else { None };
    }
    match values.named_child(at as u32) {
        Some(value) => go_value(value, ctx),
        // `a, b := f()`
        None => go_given(values.named_child(0).filter(|call| values.named_child_count() == 1 && ctx.kind_of(*call) == "call_expression")?, at, ctx),
    }
}

fn extract_field_type<'a, 't>(node: Node<'t>, kind: &str, ctx: &mut ExtractCtx<'a, 't>) {
    if ctx.language == Language::CSharp && node.child_by_field_id(ctx.ids.f_body).is_some() {
        record_csharp_base_types(node, ctx);
    }
    if ctx.scope_stack.is_empty() && kind != "record_declaration" && ctx.language != Language::Go {
        return;
    }
    let relevant = matches!(
        (ctx.language, kind),
        (Language::Rust | Language::Go | Language::C | Language::Cpp, "field_declaration")
            | (Language::Rust, "type_item")
            | (
                Language::TypeScript | Language::Tsx | Language::JavaScript,
                "public_field_definition"
                    | "property_signature"
                    | "assignment_expression"
                    | "required_parameter"
                    | "optional_parameter"
            )
            | (
                Language::Java,
                "field_declaration" | "constant_declaration" | "enum_constant" | "record_declaration" | "type_parameters"
            )
            | (
                Language::CSharp,
                "field_declaration"
                    | "property_declaration"
                    | "record_declaration"
                    | "method_declaration"
            )
            | (
                Language::Php,
                "property_declaration" | "property_promotion_parameter"
            )
            | (
                Language::Kotlin,
                "property_declaration" | "class_parameter" | "enum_entry"
            )
            | (Language::Swift, "property_declaration" | "protocol_property_declaration" | "enum_entry")
            | (Language::Python, "assignment")
    );
    if !relevant {
        return;
    }
    let mut owner = ctx.scope_stack.last().cloned().unwrap_or_default();
    if ctx.language == Language::Go {
        owner = ctx.ancestors.iter().rev().find(|(outer, ..)| ctx.kind_of(*outer) == "struct_type").map_or(owner, |(outer, ..)| go_struct_name(*outer, ctx));
    }
    if owner.is_empty() && kind != "record_declaration" {
        return;
    }
    match (ctx.language, kind) {
        // Rust struct field: `pub payload: RecordPayload`
        (Language::Rust, "field_declaration") => {
            if let (Some(n), Some(t)) = (
                node.child_by_field_id(ctx.ids.f_name),
                node.child_by_field_id(ctx.ids.f_type),
            ) {
                let fname = ctx.text(n).trim();
                let fty = rust_local_type(ctx.text(t), ctx);
                if is_ident(fname) && !fty.is_empty() {
                    ctx.field_types.push((owner, fname.to_string(), fty));
                }
            }
        }
        // `impl Iterator for Parents { type Item = Ignore; }`, `impl Deref for Unit { type Target = UnitInner; }`
        (Language::Rust, "type_item") => {
            let row = match node.child_by_field_id(ctx.ids.f_name).map(|name| ctx.text(name)) {
                Some("Item") => RUST_ITEM,
                Some("Target") => RUST_DEREF,
                _ => return,
            };
            let ty = node.child_by_field_id(ctx.ids.f_type).map(|ty| rust_local_type(ctx.text(ty), ctx));
            if let Some(ty) = ty.filter(|ty| !ty.is_empty()) {
                ctx.field_types.push((owner, row.to_string(), ty));
            }
        }
        // Go struct field: `store *Store` or `a, b *Handler`
        (Language::Go, "field_declaration") => {
            if let Some(t) = node.child_by_field_id(ctx.ids.f_type) {
                let fty = written_type(ctx.text(t));
                if !fty.is_empty() {
                    if let Some(fid) = std::num::NonZeroU16::new(ctx.ids.f_name) {
                        let mut cursor = node.walk();
                        for ch in node.children_by_field_id(fid, &mut cursor) {
                            let fname = ctx.text(ch).trim();
                            if is_ident(fname) {
                                ctx.field_types.push((owner.clone(), fname.to_string(), fty.clone()));
                            }
                        }
                    }
                }
            }
        }
        // TS/JS class/interface field: `authSvc: AuthService` or `private readonly svc = new AuthService()` / `Foo.fromContainer(...)`
        (
            Language::TypeScript | Language::Tsx | Language::JavaScript,
            "public_field_definition" | "property_signature",
        ) => {
            if let Some(n) = node.child_by_field_id(ctx.ids.f_name) {
                let fname = ctx.text(n).trim();
                if !is_ident(fname) {
                    return;
                }
                let fty = node
                    .child_by_field_id(ctx.ids.f_type)
                    .map(|t| ts_type_name(t, ctx))
                    .filter(|s| !s.is_empty())
                    .map(|t| {
                        ctx.lookup_local_type(&t)
                            .filter(|b| !b.starts_with('@'))
                            .unwrap_or(t)
                    })
                    .or_else(|| {
                        node.child_by_field_id(ctx.ids.f_value)
                            .and_then(|v| extract_js_rhs_type(v, ctx))
                    });
                if let Some(fty) = fty {
                    ctx.field_types.push((owner, fname.to_string(), fty));
                }
            }
        }
        // TS/JS `this.routesResolver = new RoutesResolver(...)` constructor/method assignment
        (
            Language::TypeScript | Language::Tsx | Language::JavaScript,
            "assignment_expression",
        ) => {
            if let (Some(lhs), Some(rhs)) = (
                node.child_by_field_id(ctx.ids.f_left),
                node.child_by_field_id(ctx.ids.f_right),
            ) {
                if ctx.kind_of(lhs) == "member_expression" {
                    let raw = ctx.text(lhs).trim();
                    if let Some(attr) = raw.strip_prefix("this.") {
                        if is_ident(attr) {
                            if let Some(fty) = extract_js_rhs_type(rhs, ctx) {
                                ctx.field_types.push((owner, attr.to_string(), fty));
                            }
                        }
                    }
                }
            }
        }
        // TS constructor parameter properties:
        // `constructor(private readonly guardsConsumer: GuardsConsumer, @Optional() protected host?: HttpAdapterHost)`
        (
            Language::TypeScript | Language::Tsx | Language::JavaScript,
            "required_parameter" | "optional_parameter",
        ) => {
            let in_ctor = ctx
                .active_fn_stack
                .last()
                .map(|f| f == "constructor" || f.ends_with("::constructor"))
                .unwrap_or(false);
            if !in_ctor {
                return;
            }
            let has_prop_modifier = has_ts_param_property_modifier(node, ctx);
            if !has_prop_modifier {
                return;
            }
            if let Some((fname, mut fty)) = extract_ts_param_name_and_type(node, ctx) {
                if let Some(bound) = ctx.lookup_local_type(&fty).filter(|b| !b.starts_with('@')) {
                    fty = bound;
                }
                ctx.field_types.push((owner, fname, fty));
            }
        }
        // Python class attribute types (`self.resolver: URLResolver = ...`, `self.router = ConnectionRouter()`,
        // `self.highlighter = highlighter or ReprHighlighter()`, or class-body typed fields `default_router: ConnectionRouter`)
        (Language::Python, "assignment") => {
            let Some(lhs) = node.child_by_field_id(ctx.ids.f_left) else {
                return;
            };
            let ann_ty = node.child_by_field_id(ctx.ids.f_type).and_then(|ty| python_type(ty, ctx));
            let rhs_node = node.child_by_field_id(ctx.ids.f_right);
            let rhs_ctor = rhs_node.and_then(|rhs| extract_py_ctor_type(rhs, ctx));
            let is_alias_ann = |t: &str| {
                matches!(t, "Callable" | "Any" | "object" | "Optional")
                    || t.ends_with("Type")
                    || t.ends_with("Callable")
                    || t.ends_with("Callback")
            };
            let inferred_ty = match (ann_ty, rhs_ctor) {
                (Some(a), Some(c)) if is_alias_ann(&a) => Some(c),
                (Some(a), _) => Some(a),
                (None, Some(c)) => Some(c),
                (None, None) => rhs_node.and_then(|rhs| {
                    if ctx.kind_of(rhs) == "identifier" {
                        ctx.lookup_local_type(ctx.text(rhs).trim())
                            .filter(|t| !t.starts_with('@'))
                    } else if ctx.kind_of(rhs) == "boolean_operator" {
                        rhs.child_by_field_id(ctx.ids.f_left)
                            .filter(|n| ctx.kind_of(n) == "identifier")
                            .and_then(|n| ctx.lookup_local_type(ctx.text(n).trim()))
                            .filter(|t| !t.starts_with('@'))
                            .or_else(|| {
                                rhs.child_by_field_id(ctx.ids.f_right)
                                    .filter(|n| ctx.kind_of(n) == "identifier")
                                    .and_then(|n| ctx.lookup_local_type(ctx.text(n).trim()))
                                    .filter(|t| !t.starts_with('@'))
                            })
                    } else {
                        None
                    }
                }),
            };
            let Some(fty) = inferred_ty else {
                return;
            };
            if ctx.kind_of(lhs) == "attribute" {
                let txt = ctx.text(lhs).trim();
                if let Some(attr) = txt.strip_prefix("self.") {
                    if is_ident(attr) {
                        ctx.field_types.push((owner, attr.to_string(), fty));
                    }
                }
            } else if ctx.kind_of(lhs) == "identifier" && ctx.active_fn_stack.is_empty() {
                let fname = ctx.text(lhs).trim();
                if is_ident(fname) {
                    ctx.field_types.push((owner, fname.to_string(), fty));
                }
            }
        }
        // Java fields, constants, enum constants, and record components
        (Language::Java, "field_declaration" | "constant_declaration") => {
            if let Some(ty_node) = node.child_by_field_id(ctx.ids.f_type) {
                let fty = java_type_name(ctx.text(ty_node));
                if !fty.is_empty() {
                    let mut cur = node.walk();
                    for ch in node.named_children(&mut cur) {
                        if ctx.kind_of(ch) == "variable_declarator" {
                            if let Some(vn) = ch.child_by_field_id(ctx.ids.f_name) {
                                let fname = ctx.text(vn).trim();
                                if is_ident(fname) {
                                    ctx.field_types.push((owner.clone(), fname.to_string(), fty.clone()));
                                }
                            }
                        }
                    }
                }
            }
        }
        // `class Store<M extends Map<K, V>>`: what a field of the type `M` is in this class. In one
        // that extends `Store<SortedMap<K, V>>` it is something else.
        (Language::Java, "type_parameters") => {
            let class = ctx.parent_of(node).filter(|outer| !matches!(ctx.kind_of(*outer), "method_declaration" | "constructor_declaration"));
            let Some(end) = class.map(|class| class.end_byte()) else { return };
            for (var, bounds, _) in ctx.java_type_vars.iter().filter(|(.., var_end)| *var_end == end) {
                ctx.field_types.push((owner.clone(), format!("{JAVA_TYPE_VAR}{var}"), bounds.clone()));
            }
        }
        (Language::Java, "enum_constant") => {
            if let Some(vn) = node.child_by_field_id(ctx.ids.f_name) {
                let cname = ctx.text(vn).trim();
                if is_ident(cname) {
                    ctx.field_types.push((owner.clone(), cname.to_string(), owner));
                }
            }
        }
        (Language::Java, "record_declaration") => {
            if let (Some(rn), Some(params)) = (
                node.child_by_field_id(ctx.ids.f_name),
                node.child_by_field_id(ctx.ids.f_parameters),
            ) {
                let rname = ctx.text(rn).trim().to_string();
                let mut cur = params.walk();
                for ch in params.named_children(&mut cur) {
                    if ctx.kind_of(ch) == "formal_parameter" {
                        if let (Some(tn), Some(nn)) = (
                            ch.child_by_field_id(ctx.ids.f_type),
                            ch.child_by_field_id(ctx.ids.f_name),
                        ) {
                            let fty = java_type_name(ctx.text(tn));
                            let fname = ctx.text(nn).trim();
                            if !fty.is_empty() && is_ident(fname) {
                                ctx.field_types.push((rname.clone(), fname.to_string(), fty));
                            }
                        }
                    }
                }
            }
        }
        // C# fields, properties, positional record properties, and extension methods
        (Language::CSharp, "field_declaration") => {
            let mut cur = node.walk();
            for ch in node.named_children(&mut cur) {
                if ctx.kind_of(ch) == "variable_declaration" {
                    if let Some(ty_node) = ch.child_by_field_id(ctx.ids.f_type) {
                        let fty = ctx.csharp_type(ctx.text(ty_node));
                        if !fty.is_empty() {
                            let mut vcur = ch.walk();
                            for vch in ch.named_children(&mut vcur) {
                                if ctx.kind_of(vch) == "variable_declarator" {
                                    if let Some(vn) = vch.child_by_field_id(ctx.ids.f_name) {
                                        let fname = ctx.text(vn).trim();
                                        if is_ident(fname) {
                                            ctx.field_types.push((
                                                owner.clone(),
                                                fname.to_string(),
                                                fty.clone(),
                                            ));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        (Language::CSharp, "property_declaration") => {
            if let (Some(ty_node), Some(nn)) = (
                node.child_by_field_id(ctx.ids.f_type),
                node.child_by_field_id(ctx.ids.f_name),
            ) {
                let fty = ctx.csharp_type(ctx.text(ty_node));
                let fname = ctx.text(nn).trim();
                if !fty.is_empty() && is_ident(fname) {
                    ctx.field_types.push((owner, fname.to_string(), fty));
                }
            }
        }
        (Language::CSharp, "record_declaration") => {
            if let Some(rn) = node.child_by_field_id(ctx.ids.f_name) {
                let rname = ctx.text(rn).trim().to_string();
                let mut cur = node.walk();
                for ch in node.named_children(&mut cur) {
                    if ctx.kind_of(ch) == "parameter_list" {
                        let mut pcur = ch.walk();
                        for pch in ch.named_children(&mut pcur) {
                            if ctx.kind_of(pch) == "parameter" {
                                if let (Some(tn), Some(nn)) = (
                                    pch.child_by_field_id(ctx.ids.f_type),
                                    pch.child_by_field_id(ctx.ids.f_name),
                                ) {
                                    let fty = ctx.csharp_type(ctx.text(tn));
                                    let fname = ctx.text(nn).trim();
                                    if !fty.is_empty() && is_ident(fname) {
                                        ctx.field_types.push((
                                            rname.clone(),
                                            fname.to_string(),
                                            fty,
                                        ));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        (Language::CSharp, "method_declaration") => {
            // Q3.4: Record C# extension methods `static R Method(this TargetType x, ...)`
            // under synthetic owner `@ext:<TargetType>` -> `(method_name, defining_static_class)`.
            if let Some(mn) = node.child_by_field_id(ctx.ids.f_name) {
                let mname = ctx.text(mn).trim();
                if is_ident(mname) {
                    let mut cur = node.walk();
                    for ch in node.named_children(&mut cur) {
                        if ctx.kind_of(ch) == "parameter_list" {
                            let mut pcur = ch.walk();
                            if let Some(first_param) = ch
                                .named_children(&mut pcur)
                                .find(|p| ctx.kind_of(*p) == "parameter")
                            {
                                let mut mcur = first_param.walk();
                                let has_this = first_param
                                    .named_children(&mut mcur)
                                    .any(|mc| ctx.kind_of(mc) == "modifier" && ctx.text(mc).trim() == "this");
                                if has_this {
                                    if let Some(tn) = first_param.child_by_field_id(ctx.ids.f_type) {
                                        let mut target_ty = ctx.csharp_type(ctx.text(tn));
                                        // Built-in types too (`this string str`).
                                        let raw_ty = ctx.text(tn).trim().trim_end_matches('?');
                                        if target_ty.is_empty() && is_ident(raw_ty) && raw_ty != "var" {
                                            target_ty = raw_ty.to_string();
                                        }
                                        if !target_ty.is_empty() {
                                            ctx.field_types.push((
                                                format!("@ext:{}", target_ty),
                                                mname.to_string(),
                                                owner.clone(),
                                            ));
                                        }
                                    }
                                }
                            }
                            break;
                        }
                    }
                }
            }
        }
        // PHP typed / @var properties and constructor-promoted properties
        (Language::Php, "property_declaration") => {
            let mut fty = node
                .child_by_field_id(ctx.ids.f_type)
                .map(|tn| clean_php_type_name(ctx.text(tn)))
                .unwrap_or_default();
            if fty.is_empty() {
                let doc = ctx.doc_above(node.start_position().row + 1);
                if let Some(vt) = extract_php_var_doc_type(&doc) {
                    fty = vt;
                }
            }
            if !fty.is_empty() {
                let mut cur = node.walk();
                for ch in node.named_children(&mut cur) {
                    if ctx.kind_of(ch) == "property_element" {
                        if let Some(nn) = ch.child_by_field_id(ctx.ids.f_name) {
                            let fname = ctx.text(nn).trim().trim_start_matches('$');
                            if is_ident(fname) {
                                ctx.field_types.push((owner.clone(), fname.to_string(), fty.clone()));
                            }
                        }
                    }
                }
            }
        }
        (Language::Php, "property_promotion_parameter") => {
            if let (Some(tn), Some(nn)) = (
                node.child_by_field_id(ctx.ids.f_type),
                node.child_by_field_id(ctx.ids.f_name),
            ) {
                let fty = clean_php_type_name(ctx.text(tn));
                let fname = ctx.text(nn).trim().trim_start_matches('$');
                if !fty.is_empty() && is_ident(fname) {
                    ctx.field_types.push((owner, fname.to_string(), fty));
                }
            }
        }
        // An enum entry (`Base.newTimeout()`) is a value of its enum.
        (Language::Kotlin, "enum_entry") => {
            let mut cur = node.walk();
            let name = node.named_children(&mut cur).find(|ch| ctx.kind_of(*ch) == "identifier");
            if let Some(name) = name.map(|n| ctx.text(n).trim()).filter(|n| is_ident(n)) {
                ctx.field_types.push((owner, name.to_string(), "@entry".to_string()));
            }
        }
        // `case plain, named(String)`
        (Language::Swift, "enum_entry") => {
            let mut cur = node.walk();
            for name in node.children_by_field_name("name", &mut cur) {
                let name = unquoted(ctx.text(name).trim());
                if is_ident(name) {
                    ctx.field_types.push((owner.clone(), name.to_string(), "@entry".to_string()));
                }
            }
        }
        // Kotlin class properties & primary constructor `val`/`var` properties
        (Language::Kotlin, "property_declaration") => {
            if !ctx.is_among_locals() {
                if let Some((pname, pty)) = extract_kotlin_prop_name_and_type(node, ctx) {
                    if !pty.is_empty() {
                        ctx.field_types.push((owner, pname, pty));
                    } else {
                        // `private val source = randomSource(4)`
                        let value = node.named_child(node.named_child_count().saturating_sub(1) as u32);
                        let path = value.and_then(|value| kotlin_value_path(value, ctx)).filter(|path| path.contains(['.', '(']));
                        if let Some(path) = path {
                            ctx.field_types.push((owner, format!("{KOTLIN_VALUE}{pname}"), path));
                        }
                    }
                }
            }
        }
        (Language::Kotlin, "class_parameter") => {
            if ctx.active_fn_stack.is_empty() {
                if let Some((pname, pty)) = extract_kotlin_param_name_and_type(node, ctx) {
                    if !pty.is_empty() && !kotlin_property_hides(node, &pname, ctx) {
                        ctx.field_types.push((owner, pname, pty));
                    }
                }
            }
        }
        // Swift class/struct/enum/actor/extension stored & computed properties
        (Language::Swift, "property_declaration" | "protocol_property_declaration") => {
            if ctx.active_fn_stack.is_empty() {
                if let Some((pname, pty)) = extract_swift_prop_name_and_type(node, ctx) {
                    if !pty.is_empty() && !pty.starts_with('@') {
                        ctx.field_types.push((owner, pname, pty));
                    }
                }
            }
        }
        // C / C++ struct/class member fields: `Type member_;` / `const Type *one, *two;`
        (Language::C | Language::Cpp, "field_declaration") => {
            if ctx.scope_is_namespace.last().copied().unwrap_or(false) {
                return;
            }
            let Some(ty) = node.child_by_field_id(ctx.ids.f_type) else { return };
            let Some(names) = std::num::NonZeroU16::new(ctx.ids.f_declarator) else { return };
            let mut cursor = node.walk();
            for decl in node.children_by_field_id(names, &mut cursor) {
                let ty = ctx.cpp_return_type(ty, decl);
                let Some(name) = extract_c_declarator_name(decl, ctx).filter(|name| is_ident(name)) else { continue };
                // A field that looks like a class: `X() : Count(1)`. And one that holds no object
                // itself: `Count* count`, `Count counts[2]`.
                let is_object = matches!(ctx.kind_of(decl), "identifier" | "field_identifier");
                let is_class_like = name.starts_with(|c: char| c.is_ascii_uppercase());
                if ctx.language == Language::Cpp && (is_class_like || !is_object && !ty.is_empty()) {
                    let what = if is_object { "" } else { CPP_INIT_PLAIN };
                    ctx.field_types.push((owner.clone(), format!("{CPP_CLASS_LIKE_FIELD}{name}"), what.to_string()));
                }
                if !ty.is_empty() {
                    ctx.field_types.push((owner.clone(), name, ty));
                }
            }
        }
        _ => {}
    }
}

fn extract_js_rhs_type(val: Node, ctx: &ExtractCtx) -> Option<String> {
    if matches!(ctx.kind_of(val), "as_expression" | "satisfies_expression") {
        // `const c = {} as ClientProxy` / `const svc = raw as MyService`
        let ty_node = val.named_child(1)?;
        let t = clean_type_name(ctx.text(ty_node));
        return if t.is_empty() { None } else { Some(t) };
    }
    if ctx.kind_of(val) == "new_expression" {
        let ctor = val.child_by_field_id(ctx.ids.f_constructor)?;
        // `new Curves['LineCurve']()`
        let name = match ctx.kind_of(ctor) {
            "subscript_expression" => ctx.text(ctor.child_by_field_name("index")?).trim_matches(['\'', '"']),
            _ => ctx.text(ctor),
        };
        let t = clean_type_name(name);
        return if t.is_empty() || ctx.kind_of(ctor) == "subscript_expression" && !name.starts_with(|c: char| c.is_ascii_uppercase()) {
            None
        } else {
            Some(t)
        };
    }
    if ctx.kind_of(val) == "call_expression" {
        // Static factory methods returning an instance of their owning class:
        // `ExternalContextCreator.fromContainer(container)` -> `ExternalContextCreator`
        let func = val.child_by_field_id(ctx.ids.f_function)?;
        if ctx.kind_of(func) == "member_expression" {
            let obj = func.child_by_field_id(ctx.ids.f_object).map(|n| ctx.text(n).trim())?;
            let prop = func.child_by_field_id(ctx.ids.f_property).map(|n| ctx.text(n).trim())?;
            let is_pascal = obj.len() >= 2
                && obj.chars().next().map(|c| c.is_ascii_uppercase()).unwrap_or(false)
                && obj.chars().any(|c| c.is_ascii_lowercase());
            let is_factory = prop.starts_with("from")
                || prop.starts_with("create")
                || prop.starts_with("make")
                || prop.starts_with("build")
                || prop == "of";
            if is_pascal && is_factory {
                let t = clean_type_name(obj);
                if !t.is_empty() {
                    return Some(t);
                }
            }
        }
    }
    None
}

/// The type in an annotation. `x: Final = Store()` and `x: Any` say nothing of it.
fn python_type(annotation: Node, ctx: &ExtractCtx) -> Option<String> {
    Some(clean_type_name(ctx.text(annotation))).filter(|ty| !ty.is_empty() && !is_no_python_type(ty))
}

fn is_no_python_type(name: &str) -> bool {
    matches!(name, "Any" | "Final" | "ClassVar")
}

fn extract_py_ctor_type(val: Node, ctx: &ExtractCtx) -> Option<String> {
    let is_pascal_type = |s: &str| -> bool {
        !s.is_empty()
            && s.chars()
                .next()
                .map(|c| c.is_ascii_uppercase())
                .unwrap_or(false)
            && !s.contains('_')
            && (s.len() == 1 || s.chars().any(|c| c.is_ascii_lowercase()) || s.len() <= 5)
    };
    let unwrap_py_subscript = |sub_node: Node| -> Option<String> {
        let value = sub_node.child_by_field_id(ctx.ids.f_value)?;
        let base_raw = strip_trailing_call_args(ctx.text(value).trim());
        let base_tail = base_raw.rsplit('.').next().unwrap_or(base_raw).trim();
        // Transparent typing wrappers: `Annotated[Model, Field(...)]`, `Optional[Model]`, etc. -> `Model`
        if matches!(
            base_tail,
            "Annotated" | "Optional" | "Final" | "ClassVar" | "Required" | "NotRequired" | "Type"
        ) {
            if let Some(arg) = sub_node.child_by_field_id(ctx.ids.f_subscript) {
                let first_arg = ctx.text(arg).split(',').next().unwrap_or("").trim();
                let inner = clean_type_name(first_arg);
                if is_pascal_type(&inner) {
                    return Some(inner);
                }
            }
            return None;
        }
        let clean = clean_type_name(base_tail);
        if is_pascal_type(&clean) {
            Some(clean)
        } else {
            None
        }
    };

    match ctx.kind_of(val) {
        "call" => {
            let func = val.child_by_field_id(ctx.ids.f_function)?;
            if ctx.kind_of(func) == "subscript" {
                return unwrap_py_subscript(func);
            }
            let raw = strip_trailing_call_args(ctx.text(func).trim());
            let tail = raw.rsplit('.').next().unwrap_or(raw).trim();
            // Bounded `TypeVar('ErrorDataT', bound=ErrorDetails)` (including aliased
            // `TypingExtensionsTypeVar('ErrorDataT', bound=ErrorDetails)`) -> bind to `ErrorDetails`
            if tail == "TypeVar" || tail.ends_with("TypeVar") {
                if let Some(args) = val.child_by_field_id(ctx.ids.f_arguments) {
                    let mut cursor = args.walk();
                    for ch in args.named_children(&mut cursor) {
                        if ctx.kind_of(ch) == "keyword_argument" {
                            let k = ch
                                .child_by_field_id(ctx.ids.f_name)
                                .map(|n| ctx.text(n).trim())
                                .unwrap_or("");
                            if k == "bound" {
                                if let Some(bv) = ch.child_by_field_id(ctx.ids.f_value) {
                                    let bty = clean_type_name(ctx.text(bv));
                                    if is_pascal_type(&bty) {
                                        return Some(bty);
                                    }
                                }
                            }
                        }
                    }
                }
                return None;
            }
            let clean = clean_type_name(tail);
            if is_pascal_type(&clean) {
                Some(clean)
            } else {
                None
            }
        }
        "subscript" => unwrap_py_subscript(val),
        "conditional_expression" => {
            // `highlighter = JSONHighlighter() if highlight else NullHighlighter()`
            val.named_child(0)
                .and_then(|c| extract_py_ctor_type(c, ctx))
                .or_else(|| {
                    val.named_child(2)
                        .and_then(|c| extract_py_ctor_type(c, ctx))
                })
        }
        "boolean_operator" => {
            // `self.highlighter = highlighter or ReprHighlighter()`
            val.child_by_field_id(ctx.ids.f_left)
                .and_then(|c| extract_py_ctor_type(c, ctx))
                .or_else(|| {
                    val.child_by_field_id(ctx.ids.f_right)
                        .and_then(|c| extract_py_ctor_type(c, ctx))
                })
        }
        "parenthesized_expression" => val
            .named_child(0)
            .and_then(|c| extract_py_ctor_type(c, ctx)),
        _ => None,
    }
}

fn extract_py_rhs_binding(val: Node, ctx: &ExtractCtx) -> Option<String> {
    let inner = match ctx.kind_of(val) {
        "await" | "parenthesized_expression" => val.named_child(0)?,
        _ => val,
    };
    if let Some(ctor) = extract_py_ctor_type(inner, ctx) {
        return Some(ctor);
    }
    if ctx.kind_of(inner) == "boolean_operator" {
        return inner
            .child_by_field_id(ctx.ids.f_left)
            .and_then(|c| extract_py_rhs_binding(c, ctx))
            .or_else(|| {
                inner
                    .child_by_field_id(ctx.ids.f_right)
                    .and_then(|c| extract_py_rhs_binding(c, ctx))
            });
    }
    if ctx.kind_of(inner) == "conditional_expression" {
        return inner
            .named_child(0)
            .and_then(|c| extract_py_rhs_binding(c, ctx))
            .or_else(|| {
                inner
                    .named_child(2)
                    .and_then(|c| extract_py_rhs_binding(c, ctx))
            });
    }
    if ctx.kind_of(inner) == "attribute" {
        return value_type(inner, ctx);
    }
    if ctx.kind_of(inner) == "identifier" {
        let ident = ctx.text(inner).trim();
        if is_ident(ident) {
            if let Some(ty) = ctx.lookup_local_type(ident) {
                return Some(ty);
            }
        }
    }
    if ctx.kind_of(inner) == "call" {
        let func = inner.child_by_field_id(ctx.ids.f_function)?;
        let raw = ctx.text(func).trim();
        let tail = raw.rsplit('.').next().unwrap_or(raw).trim();
        if is_ident(tail)
            && !matches!(
                tail,
                "str"
                    | "int"
                    | "float"
                    | "bool"
                    | "bytes"
                    | "bytearray"
                    | "list"
                    | "dict"
                    | "set"
                    | "frozenset"
                    | "tuple"
                    | "len"
                    | "range"
                    | "open"
                    | "print"
                    | "type"
                    | "isinstance"
                    | "issubclass"
                    | "getattr"
                    | "setattr"
                    | "hasattr"
                    | "super"
                    | "next"
                    | "iter"
                    | "zip"
                    | "map"
                    | "filter"
                    | "enumerate"
                    | "sorted"
                    | "reversed"
                    | "any"
                    | "all"
                    | "min"
                    | "max"
                    | "sum"
                    | "abs"
                    | "round"
                    | "format"
                    | "repr"
                    | "id"
                    | "hash"
                    | "callable"
                    | "vars"
                    | "dir"
                    | "object"
            )
        {
            return value_type(inner, ctx).or_else(|| Some(format!("@ret:{}", tail)));
        }
    }
    None
}

fn has_ts_param_property_modifier(node: Node, ctx: &ExtractCtx) -> bool {
    let mut cursor = node.walk();
    for ch in node.children(&mut cursor) {
        if matches!(
            ctx.kind_of(ch),
            "accessibility_modifier" | "readonly" | "override_modifier"
        ) {
            return true;
        }
        if matches!(
            ctx.text(ch).trim(),
            "public" | "private" | "protected" | "readonly" | "override"
        ) {
            return true;
        }
    }
    false
}

fn extract_ts_param_name_and_type(node: Node, ctx: &ExtractCtx) -> Option<(String, String)> {
    let pat = node.child_by_field_id(ctx.ids.f_pattern)?;
    let ty_node = node.child_by_field_id(ctx.ids.f_type)?;
    let fname = ctx.text(pat).trim();
    if !is_ident(fname) {
        return None;
    }
    let fty = ts_type_name(ty_node, ctx);
    if fty.is_empty() {
        return None;
    }
    Some((fname.to_string(), fty))
}

/// The type that a TypeScript value is declared with. `App["scene"]` is the path to what `App` gives its `scene`, and
/// `Pick<Scene, "getElement">` a `Scene`.
fn ts_type_name(ty: Node, ctx: &ExtractCtx) -> String {
    let only = ts_only_type(ty, ctx);
    let whole = only.filter(|ty| ctx.kind_of(*ty) == "generic_type").and_then(|ty| {
        let is_part = matches!(ctx.text(ty.named_child(0)?), "Pick" | "Omit");
        ty.named_child(1)?.named_child(0).filter(|_| is_part)
    });
    match (whole, only.and_then(|ty| ts_member_type(ty, ctx))) {
        (Some(whole), _) => ts_type_name(whole, ctx),
        (_, Some(path)) => format!("{VALUE_PATH}={path}"),
        _ if only.is_some_and(|ty| ctx.text(ty).starts_with("InstanceType<")) => only.and_then(|ty| ts_named_type(ty, ctx)).unwrap_or_default(),
        _ => clean_type_name(ctx.text(ty).trim_start_matches(':')),
    }
}

/// `App` in `: (App | null)`.
fn ts_only_type<'t>(ty: Node<'t>, ctx: &ExtractCtx<'_, 't>) -> Option<Node<'t>> {
    match ctx.kind_of(ty) {
        "type_annotation" | "parenthesized_type" => ts_only_type(ty.named_child(0)?, ctx),
        "union_type" => {
            let mut cursor = ty.walk();
            let mut parts = ty.named_children(&mut cursor).filter(|part| !matches!(ctx.text(*part), "null" | "undefined"));
            let only = parts.next().filter(|_| parts.next().is_none())?;
            ts_only_type(only, ctx)
        }
        _ => Some(ty),
    }
}

/// `App` for `App`, `App<T>` and `InstanceType<typeof App>`.
fn ts_named_type(ty: Node, ctx: &ExtractCtx) -> Option<String> {
    let text = ctx.text(ty);
    match ctx.kind_of(ty) {
        "type_identifier" => Some(text.to_string()),
        "generic_type" => {
            let class = text.strip_prefix("InstanceType<").and_then(|of| of.trim_start().strip_prefix("typeof "));
            Some(class.map_or_else(|| clean_type_name(text), |class| class.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ',' | '>')).to_string()))
        }
        _ => None,
    }
}

/// `App.scene` for `App["scene"]`.
fn ts_member_type(ty: Node, ctx: &ExtractCtx) -> Option<String> {
    if ctx.kind_of(ty) != "lookup_type" {
        return None;
    }
    let (of, member) = (ty.named_child(0)?, ctx.text(ty.named_child(1)?));
    let of = ts_named_type(of, ctx).or_else(|| ts_member_type(of, ctx))?;
    let name = member.trim_matches(['"', '\'']);
    (name != member && is_ident(name) && of.split('.').all(is_ident)).then(|| format!("{of}.{name}"))
}

/// ES-module detection for the cross-file visibility gate: a TS/TSX/JS file with at least one
/// top-level `import` / `export` statement (incl. `export {}`, `export default`, `export =`,
/// `import x = require()`). Declaration files (`.d.ts`) and CommonJS files (`.cjs`, or any top-level
/// `module.exports` / `exports.x =` assignment, whose exports keep `exported = 0`) never count:
/// their top-level declarations stay visible to other files.
fn ts_file_is_es_module(root: Node, rel_path: &str, ctx: &ExtractCtx) -> bool {
    let lower = rel_path.to_ascii_lowercase();
    if lower.ends_with(".d.ts")
        || lower.ends_with(".d.mts")
        || lower.ends_with(".d.cts")
        || lower.ends_with(".cjs")
    {
        return false;
    }
    let mut has_esm = false;
    let mut c = root.walk();
    for ch in root.named_children(&mut c) {
        match ctx.kind_of(ch) {
            "import_statement" | "export_statement" => has_esm = true,
            "expression_statement" => {
                let Some(e) = ch.named_child(0) else {
                    continue;
                };
                if ctx.kind_of(e) == "assignment_expression" {
                    if let Some(lhs) = e.child_by_field_id(ctx.ids.f_left) {
                        let l = ctx.text(lhs).trim();
                        if l.starts_with("module.exports") || l.starts_with("exports.") {
                            return false;
                        }
                    }
                }
            }
            _ => {}
        }
    }
    has_esm
}

/// Component wrappers that return the wrapped component (`React.memo`, `forwardRef`, mobx `observer`).
const TS_COMPONENT_WRAPPERS: &[&str] = &["memo", "forwardRef", "observer"];

/// `memo(X)`, `React.memo(X, areEqual)`, `memo(forwardRef(X))`, `(memo(X))` -> the `X` node;
/// any other expression is returned unchanged. `export default memo(X)` exports `X` exactly like
/// `export default X`.
fn unwrap_component_wrappers<'t>(val: Node<'t>, ctx: &ExtractCtx<'_, 't>) -> Node<'t> {
    let mut v = val;
    loop {
        match ctx.kind_of(v) {
            "parenthesized_expression" | "as_expression" | "satisfies_expression" => {
                let Some(inner) = v.named_child(0) else {
                    return v;
                };
                v = inner;
            }
            "call_expression" => {
                let Some(f) = v.child_by_field_id(ctx.ids.f_function) else {
                    return v;
                };
                let callee = ctx.text(f).trim();
                let last = callee.rsplit('.').next().unwrap_or(callee);
                if !matches!(ctx.kind_of(f), "identifier" | "member_expression")
                    || !TS_COMPONENT_WRAPPERS.contains(&last)
                {
                    return v;
                }
                let Some(first) = v
                    .child_by_field_id(ctx.ids.f_arguments)
                    .and_then(|args| args.named_child(0))
                else {
                    return v;
                };
                v = first;
            }
            _ => return v,
        }
    }
}

/// `true` when a TS/JS destructuring source is a module load (`require('./x')`, `await import('./x')`,
/// `require('./x').default`, `await Promise.all([import('./a'), ...])`, `await wrap(import('./x'), ..)`):
/// those destructured names keep
/// resolving through the import/global tiers.
/// `() => {}`, `exports.run = function() {}`, and `(function() { .. }())`, which often gives a function
/// of the same name.
fn js_is_function_value(val: Node, ctx: &ExtractCtx) -> bool {
    let val = ts_unwrap_parens(val);
    match ctx.kind_of(val) {
        "arrow_function" | "function_expression" | "generator_function" | "class" => true,
        "assignment_expression" => val.child_by_field_id(ctx.ids.f_right).is_some_and(|val| js_is_function_value(val, ctx)),
        "call_expression" => val.child_by_field_id(ctx.ids.f_function).is_some_and(|called| {
            matches!(ctx.kind_of(ts_unwrap_parens(called)), "arrow_function" | "function_expression")
        }),
        _ => false,
    }
}

fn ts_is_module_load_value(val: Node, ctx: &ExtractCtx) -> bool {
    // `await import('./a.js').then(({ run }) => run)`
    if ctx.text(val).trim_start_lit("await ").starts_with("import(") {
        return true;
    }
    const TEST_LOADERS: &[&str] = &[
        "vi.importActual",
        "vi.importMock",
        "vitest.importActual",
        "jest.requireActual",
        "jest.requireMock",
        "importOriginal",
    ];
    // tree-sitter-typescript reads `await vi.importActual<typeof import('x')>('x')` as the comparisons
    // `(await vi.importActual) < typeof import('x') > ('x')`: follow the leftmost operand.
    if ctx.kind_of(val) == "binary_expression" {
        let mut l = val;
        while ctx.kind_of(l) == "binary_expression" {
            match l.child_by_field_id(ctx.ids.f_left) {
                Some(x) => l = x,
                None => break,
            }
        }
        while matches!(ctx.kind_of(l), "await_expression" | "parenthesized_expression") {
            match l.named_child(0) {
                Some(x) => l = x,
                None => break,
            }
        }
        return TEST_LOADERS.contains(&ctx.text(l).trim());
    }
    let mut v = val;
    let mut awaited = false;
    loop {
        match ctx.kind_of(v) {
            "parenthesized_expression" | "await_expression" | "as_expression"
            | "non_null_expression" | "satisfies_expression" => {
                awaited |= ctx.kind_of(v) == "await_expression";
                let Some(inner) = v.named_child(0) else {
                    return false;
                };
                v = inner;
            }
            "member_expression" => {
                let Some(obj) = v.child_by_field_id(ctx.ids.f_object) else {
                    return false;
                };
                v = obj;
            }
            "call_expression" => {
                let Some(mut f) = v.child_by_field_id(ctx.ids.f_function) else {
                    return false;
                };
                // `vi.importActual<typeof import('x')>('x')`: the callee is an instantiation expression.
                if ctx.kind_of(f) == "instantiation_expression" {
                    if let Some(inner) = f.named_child(0) {
                        f = inner;
                    }
                }
                if ctx.kind_of(f) == "import" || ctx.text(f).trim() == "require" {
                    return true;
                }
                // Test-runner module loaders: `await vi.importActual<typeof import('x')>('x')`,
                // `jest.requireActual('x')`, and the `importOriginal()` parameter of a `vi.mock` factory.
                if TEST_LOADERS.contains(&ctx.text(f).trim()) {
                    return true;
                }
                // `await importFresh()` where this file declares `const importFresh = async () => {
                // vi.resetModules(); return import('./x') }` (or a function declaration doing the same).
                if awaited
                    && ctx.kind_of(f) == "identifier"
                    && ts_helper_returns_module(ctx.text(f).trim(), v, ctx)
                {
                    return true;
                }
                // `await Promise.all([import('./a'), import('./b')])`: every element is a module load.
                if matches!(ctx.text(f).trim(), "Promise.all" | "Promise.allSettled") {
                    let arr = v
                        .child_by_field_id(ctx.ids.f_arguments)
                        .and_then(|args| args.named_child(0))
                        .filter(|a| ctx.kind_of(a) == "array");
                    if let Some(arr) = arr {
                        let mut cur = arr.walk();
                        let elems: Vec<Node> = arr.named_children(&mut cur).collect();
                        return !elems.is_empty()
                            && elems.iter().all(|e| ts_is_module_load_value(*e, ctx));
                    }
                }
                // `await waitForAbort(import('./x'), signal)`: a helper that passes a module load
                // through (its first argument) still yields that module.
                return v
                    .child_by_field_id(ctx.ids.f_arguments)
                    .and_then(|args| args.named_child(0))
                    .is_some_and(|first| {
                        ctx.kind_of(first) == "call_expression"
                            && first
                                .child_by_field_id(ctx.ids.f_function)
                                .is_some_and(|f| ctx.kind_of(f) == "import" || ctx.text(f).trim() == "require")
                    });
            }
            _ => return false,
        }
    }
}

/// `true` when the file declares a top-level helper `name` (arrow const or function declaration)
/// whose body is `import(...)` or ends in `return import(...)` / `return require(...)`.
fn ts_helper_returns_module(name: &str, at: Node, ctx: &ExtractCtx) -> bool {
    if !is_ident(name) {
        return false;
    }
    let mut root = at;
    while let Some(p) = root.parent() {
        root = p;
    }
    let is_load = |n: Node| -> bool {
        let mut x = n;
        while matches!(ctx.kind_of(x), "await_expression" | "parenthesized_expression") {
            match x.named_child(0) {
                Some(i) => x = i,
                None => return false,
            }
        }
        ctx.kind_of(x) == "call_expression"
            && x.child_by_field_id(ctx.ids.f_function)
                .is_some_and(|f| ctx.kind_of(f) == "import" || ctx.text(f).trim() == "require")
    };
    let body_returns_load = |body: Node| -> bool {
        if ctx.kind_of(body) != "statement_block" {
            return is_load(body);
        }
        let mut c = body.walk();
        let last = body.named_children(&mut c).filter(|n| ctx.kind_of(n) != "comment").last();
        last.is_some_and(|st| {
            ctx.kind_of(st) == "return_statement" && st.named_child(0).is_some_and(is_load)
        })
    };
    let mut c = root.walk();
    for st in root.named_children(&mut c) {
        let st = if ctx.kind_of(st) == "export_statement" {
            match st.child_by_field_id(ctx.ids.f_declaration) {
                Some(d) => d,
                None => continue,
            }
        } else {
            st
        };
        match ctx.kind_of(st) {
            "function_declaration" => {
                if st.child_by_field_id(ctx.ids.f_name).is_some_and(|n| ctx.text(n).trim() == name) {
                    return st.child_by_field_id(ctx.ids.f_body).is_some_and(body_returns_load);
                }
            }
            "lexical_declaration" | "variable_declaration" => {
                let mut dc = st.walk();
                for d in st.named_children(&mut dc) {
                    if ctx.kind_of(d) != "variable_declarator"
                        || !d.child_by_field_id(ctx.ids.f_name).is_some_and(|n| ctx.text(n).trim() == name)
                    {
                        continue;
                    }
                    let Some(val) = d.child_by_field_id(ctx.ids.f_value) else {
                        return false;
                    };
                    return matches!(ctx.kind_of(val), "arrow_function" | "function_expression" | "function")
                        && val.child_by_field_id(ctx.ids.f_body).is_some_and(body_returns_load);
                }
            }
            _ => {}
        }
    }
    false
}

/// Destructuring key of a TS/JS `pair_pattern` (`{ key: local }`), if it is a plain identifier name.
fn ts_pattern_key<'a>(pair: Node, ctx: &ExtractCtx<'a, '_>) -> Option<&'a str> {
    let key = pair.child_by_field_id(ctx.ids.f_key)?;
    let raw = match ctx.kind_of(key) {
        "property_identifier" => ctx.text(key).trim(),
        "string" => ctx.text(key).trim().trim_matches(|c| c == '\'' || c == '"'),
        _ => return None,
    };
    is_ident(raw).then_some(raw)
}

/// Where a TS/JS destructuring pattern takes its values from (selects the binding tag).
#[derive(Clone, Copy, PartialEq, Eq)]
enum TsPatternSource {
    /// `const { k: v } = x`: `@destr:<key>`. Array elements (`const [a, setA] = useA()`) use their own
    /// name, marked `@destr:[]<name><-<fn>`, and only when the value comes from a plain call `fn(...)`;
    /// any other array element is `@local:pattern`.
    Value,
    /// `function f({ onSave }) {}`: object-pattern names `@param:<key>`, everything else `@local:pattern`.
    Param,
    /// `catch ({ message })`, `for (const { a } of xs)`, rest elements: `@local:pattern`.
    Local,
}

/// Tag for pattern-bound locals that have no key to follow (`catch`, `for-of`, rest, array params):
/// skipped by bare calls exactly like `@local`, but transparent to receiver lookups.
pub const TS_PATTERN_LOCAL_TAG: &str = "@local:pattern";

/// In front of each type of a C++ variable that has several in one function, with the lines of
/// its block: `\x1f12-20:Foo\x1f40-52:Bar`.
const NEXT_BINDING: char = '\x1f';

/// The owner of the bases of a C# class with type parameters (`record_csharp_base_types`).
pub(crate) const CSHARP_BASE: &str = "@base:";

/// In front of a C# receiver that is a value without a name (`csharp_value`).
pub(crate) const CSHARP_VALUE: &str = "@value:";

/// `ParsedCall::labels` of a C# call that names types (`csharp_type_args`).
pub(crate) const CSHARP_TYPE_ARGS: &str = "@targs:";

/// The field of a C++ function that says how many arguments a call needs, and how many it may have:
/// `1-2`.
pub(crate) const CPP_DEFAULTS: &str = "@defaults";

/// In front of the name of a C++ field that starts with a capital letter, like a class.
pub(crate) const CPP_CLASS_LIKE_FIELD: &str = "@field:";
/// Java: the entry `<M` of a class with a type variable `M extends A & B` is `A&B`.
pub(crate) const JAVA_TYPE_VAR: char = '<';

/// The owner of the entry that a Go test file has for its `package a_test`, which is not the `a` of
/// the other files in its folder.
pub(crate) const GO_OUTSIDE_TEST: &str = "@outside_test";

/// The owner of the entry that a Go file of a `package main` has.
pub(crate) const GO_MAIN: &str = "@main";

/// The owner of the entry with the `//go:build` condition of a Go file.
pub(crate) const GO_BUILD: &str = "@build";

/// The variable with the classes of `cpp_test_classes`.
pub(crate) const CPP_TEST_CLASSES: &str = "__test_classes";

/// The scope of the C++ variables in a block that no function owns.
pub(crate) const CPP_LOOSE_BLOCK: &str = "<block>";

/// JS and Ruby: the name is a function of the file here, no variable (`bind_js_symbol`, `bind_ruby_method`).
pub(crate) const BLOCK_SYMBOL: &str = "@sym";

/// JS: the type of `.open` when some object of the file has the function `open` as its member `open`.
pub(crate) const JS_MEMBER: &str = "@member";

/// A local of which only the name is known. It hides the others of that name.
pub(crate) const UNTYPED_LOCAL: &str = "@any";

/// Whether the resolver learns more from it than that it hides another local.
pub(crate) fn says_type(bound: &str) -> bool {
    !matches!(bound, BLOCK_SYMBOL | UNTYPED_LOCAL)
}

/// JS: in front of the type that the default value of a parameter has, or its name.
pub(crate) const JS_LIKELY: &str = "@like:";

/// The lines of a type that holds in the whole function.
const WHOLE_FUNCTION: (usize, usize) = (1, u32::MAX as usize);

/// One of the types that `type_on_line` picks from.
fn on_lines(lines: (usize, usize), ty: &str) -> String {
    let mut types = String::new();
    push_on_lines(&mut types, lines, "", ty);
    types
}

/// Stands before the lines of a type that a variable has only because of a check (`if (x is Zip)`).
/// It says nothing about the variable on other lines.
const CHECKED: &str = "?";

/// `on_lines` behind the other types of the name. `mark` is `CHECKED` or nothing.
fn push_on_lines(types: &mut String, (from, to): (usize, usize), mark: &str, ty: &str) {
    use std::fmt::Write;
    types.reserve(ty.len() + NEXT_BINDING.len_utf8() + 14);
    let _ = write!(types, "{NEXT_BINDING}{mark}{from}-{to}:{ty}");
}

/// The name that `delegate?.items.first` starts with.
fn first_name(path: &str) -> Option<&str> {
    let end = path.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(path.len());
    Some(&path[..end]).filter(|name| is_ident(name) && !matches!(*name, "self" | "this" | "super"))
}

/// A function in another function, whose name is not below the one of the outer function.
struct InnerFn {
    qname: String,
    node: usize,
    lines: (usize, usize),
    outer: String,
    outer_node: usize,
}

pub(crate) fn name_hash(name: &str) -> u64 {
    std::hash::BuildHasher::hash_one(&crate::model::FastBuildHasher::default(), name)
}

/// A local that is declared in a node of this kind holds until its end.
fn holds_locals(language: Language, kind: &str) -> bool {
    match language {
        Language::Go => matches!(
            kind,
            "block" | "func_literal" | "function_declaration" | "method_declaration" | "for_statement" | "if_statement"
                | "expression_switch_statement" | "type_switch_statement" | "expression_case" | "type_case" | "default_case"
                | "communication_case"
        ),
        Language::Java => matches!(
            kind,
            "block" | "constructor_body" | "class_body" | "lambda_expression" | "method_declaration" | "constructor_declaration"
                | "compact_constructor_declaration" | "enhanced_for_statement" | "for_statement" | "catch_clause"
                | "switch_block_statement_group" | "switch_rule" | "try_with_resources_statement"
        ),
        Language::Kotlin => matches!(
            kind,
            "block" | "lambda_literal" | "anonymous_function" | "function_declaration" | "secondary_constructor" | "for_statement"
                | "when_entry" | "catch_block" | "class_body" | "class_declaration" | "getter" | "setter"
        ),
        Language::Rust => matches!(
            kind,
            "block" | "closure_expression" | "match_arm" | "for_expression" | "while_expression" | "if_expression"
                | "function_item" | "macro_invocation"
        ),
        Language::Swift => matches!(
            kind,
            "statements" | "lambda_literal" | "function_declaration" | "init_declaration" | "subscript_declaration" | "if_statement"
                | "while_statement" | "for_statement" | "switch_entry" | "catch_block" | "computed_setter"
        ),
        _ => false,
    }
}

/// `path ?? home`, `try path!`: a value of `name` itself, not of a member.
fn is_value_of(value: &str, name: &str) -> bool {
    let value = value.trim_start_lit("try").trim_start_matches(['?', '!', ' ', '(']);
    value.strip_prefix(name).is_some_and(|rest| {
        let rest = rest.trim_start_matches('!').trim_start();
        rest.is_empty() || rest.starts_with(')') || rest.starts_with("??") || rest.starts_with("?:") || rest.starts_with("as")
    })
}

/// The type of a local variable where `line` is, from all its types in the function. No type
/// outside the blocks that declare it.
pub(crate) fn type_on_line(types: &str, line: usize) -> Option<&str> {
    if types.starts_with(NEXT_BINDING) { block_on_line(types, line).map(|(_, ty)| ty) } else { Some(types) }
}

/// The lines of the innermost block around `line` that declares the variable, and its type there. None when it is one of
/// the whole function.
pub(crate) fn block_on_line(types: &str, line: usize) -> Option<((usize, usize), &str)> {
    let types = types.strip_prefix(NEXT_BINDING)?;
    // The innermost block, which is mostly declared last.
    let mut best: Option<((usize, usize), &str)> = None;
    for part in types.rsplit(NEXT_BINDING) {
        let Some((lines, ty)) = part.split_once(':') else { continue };
        let Some((Ok(from), Ok(to))) = lines.trim_start_matches(CHECKED).split_once('-').map(|(from, to)| (from.parse::<usize>(), to.parse::<usize>())) else {
            continue;
        };
        if from <= line && line <= to && best.is_none_or(|((first, last), _)| to - from < last - first) {
            best = Some(((from, to), ty));
        }
    }
    best
}

/// The last type of a local variable in any of its blocks that names a class.
pub(crate) fn type_in_other_block(types: &str) -> Option<&str> {
    let names_class = |ty: &&str| !ty.starts_with('@');
    let Some(types) = types.strip_prefix(NEXT_BINDING) else { return Some(types).filter(names_class) };
    let declared = types.rsplit(NEXT_BINDING).filter(|part| !part.starts_with(CHECKED));
    declared.filter_map(|part| part.split_once(':')).map(|(_, ty)| ty).find(names_class)
}

/// Key prefix inside a `@destr:` tag marking an array element (`@destr:[]startTransition<-useTransition`):
/// the element is positional, so its own name is followed only to closures in a file that declares
/// the hook `<fn>` it came from.
pub const TS_ARRAY_ELEM_MARK: &str = "[]";

/// Bind every identifier introduced by a TS/JS destructuring pattern in the current function scope.
/// The resolver follows `@destr:<key>` / `@param:<key>` ONLY by the destructured key (never by the
/// local name) into escaping closures (and, for `@destr:`, exports of imported files); see
/// `TsPatternSource` for which tag each source gets.
fn bind_ts_pattern<'a, 't>(pat: Node<'t>, src: TsPatternSource, ctx: &mut ExtractCtx<'a, 't>) {
    bind_ts_pattern_from(pat, src, None, ctx)
}

/// Plain function name a destructured value comes from: `const { mutate: save } = useSave(...)`
/// (optionally `await`ed) gives `useSave`. Recorded as `@destr:<key><-<fn>` on the top-level keys so
/// the resolver only follows the key into escaping closures OWNED by that function when the target
/// file defines it (`{ mutate } = useInstallOrUpdate()` never reaches `useReferenceSettings::mutate`).
fn ts_destructure_source_fn<'t>(value: Node<'t>, ctx: &ExtractCtx<'_, 't>) -> Option<String> {
    let mut v = value;
    while matches!(ctx.kind_of(v), "await_expression" | "parenthesized_expression" | "non_null_expression") {
        v = v.named_child(0)?;
    }
    if ctx.kind_of(v) != "call_expression" {
        return None;
    }
    let f = v.child_by_field_id(ctx.ids.f_function)?;
    let name = ctx.text(f).trim();
    (ctx.kind_of(f) == "identifier" && is_ident(name)).then(|| name.to_string())
}

fn bind_ts_pattern_from<'a, 't>(
    pat: Node<'t>,
    src: TsPatternSource,
    hint: Option<&str>,
    ctx: &mut ExtractCtx<'a, 't>,
) {
    fn bind_keyed<'a, 't>(
        local: Node<'t>,
        key: Option<&str>,
        src: TsPatternSource,
        hint: Option<&str>,
        ctx: &mut ExtractCtx<'a, 't>,
    ) {
        let var = ctx.text(local).trim();
        // Never override an earlier binding of the same name in the same block.
        if ctx.is_bound_in_js_block(var) {
            return;
        }
        let tag = match (src, key) {
            (TsPatternSource::Value, Some(k)) => match hint {
                Some(h) => format!("@destr:{}<-{}", k, h),
                None => format!("@destr:{}", k),
            },
            (TsPatternSource::Param, Some(k)) => format!("@param:{}", k),
            _ => TS_PATTERN_LOCAL_TAG.to_string(),
        };
        ctx.bind_local(var, tag);
    }
    match ctx.kind_of(pat) {
        // Array element: positional, so there is no key. A value-destructured element straight from a
        // plain call (`const [, startTransition] = useTransition()`) is tagged by its own name with the
        // array mark and its source function; any other element is `@local:pattern`.
        "identifier" => {
            let name = ctx.text(pat).trim();
            let key = match (src, hint) {
                (TsPatternSource::Value, Some(_)) => Some(format!("{}{}", TS_ARRAY_ELEM_MARK, name)),
                _ => None,
            };
            bind_keyed(pat, key.as_deref(), src, hint, ctx);
        }
        "shorthand_property_identifier_pattern" => {
            let name = ctx.text(pat).trim();
            bind_keyed(pat, Some(name), src, hint, ctx);
        }
        "object_pattern" | "array_pattern" => {
            let elem_src = if ctx.kind_of(pat) == "array_pattern" && src == TsPatternSource::Param {
                TsPatternSource::Local
            } else {
                src
            };
            let mut c = pat.walk();
            let kids: Vec<Node<'t>> = pat.named_children(&mut c).collect();
            for ch in kids {
                // Only the outermost keys come straight from the call result.
                let ch_hint = if is_ts_destructuring_pattern(ch) { None } else { hint };
                bind_ts_pattern_from(ch, elem_src, ch_hint, ctx);
            }
        }
        "pair_pattern" => {
            let key = ts_pattern_key(pat, ctx);
            let Some(mut val) = pat.child_by_field_id(ctx.ids.f_value) else {
                return;
            };
            if ctx.kind_of(val) == "assignment_pattern" {
                let Some(left) = val.child_by_field_id(ctx.ids.f_left) else {
                    return;
                };
                val = left;
            }
            if ctx.kind_of(val) == "identifier" {
                bind_keyed(val, key, src, hint, ctx);
            } else {
                bind_ts_pattern_from(val, src, None, ctx);
            }
        }
        "object_assignment_pattern" | "assignment_pattern" => {
            if let Some(left) = pat.child_by_field_id(ctx.ids.f_left) {
                bind_ts_pattern_from(left, src, hint, ctx);
            }
        }
        "rest_pattern" => {
            let mut c = pat.walk();
            let kids: Vec<Node<'t>> = pat.named_children(&mut c).collect();
            for ch in kids {
                bind_ts_pattern(ch, TsPatternSource::Local, ctx);
            }
        }
        _ => {}
    }
}

/// `true` when `params` (a `formal_parameters` node) belong to the callback of a dynamic-import
/// continuation, `import('./x').then(({ fn }) => fn())`: those parameters ARE the loaded module, so
/// their destructured names stay unbound like `const { fn } = await import('./x')`.
fn ts_params_receive_module<'t>(params: Node<'t>, ctx: &ExtractCtx<'_, 't>) -> bool {
    let Some(callable) = ctx.parent_of(params) else {
        return false;
    };
    if !matches!(ctx.kind_of(callable), "arrow_function" | "function_expression" | "function") {
        return false;
    }
    let Some(args) = ctx.parent_of(callable).filter(|a| ctx.kind_of(a) == "arguments") else {
        return false;
    };
    let Some(call) = ctx.parent_of(args).filter(|c| ctx.kind_of(c) == "call_expression") else {
        return false;
    };
    let Some(callee) = call
        .child_by_field_id(ctx.ids.f_function)
        .filter(|f| ctx.kind_of(f) == "member_expression")
    else {
        return false;
    };
    let is_then = callee
        .child_by_field_id(ctx.ids.f_property)
        .map(|p| ctx.text(p).trim() == "then")
        .unwrap_or(false);
    is_then
        && callee
            .child_by_field_id(ctx.ids.f_object)
            .map(|o| ts_is_module_load_value(o, ctx))
            .unwrap_or(false)
}

#[inline]
fn is_ts_destructuring_pattern(n: Node) -> bool {
    matches!(n.kind(), "object_pattern" | "array_pattern")
}

/// The `[]` pairs written after a Java variable's name (`String xs[]`).
fn java_declared_dims<'a, 't>(decl: Node<'t>, ctx: &ExtractCtx<'a, 't>) -> usize {
    decl.child_by_field_name("dimensions").map_or(0, |d| ctx.text(d).matches('[').count())
}

fn extract_local_binding<'a, 't>(node: Node<'t>, kind: &str, ctx: &mut ExtractCtx<'a, 't>) {
    match (ctx.language, kind) {
        // TS generic type parameter bounds: `<TInjector extends Injector = Injector>` -> bind `TInjector -> Injector`
        (Language::TypeScript | Language::Tsx, "type_parameter") => {
            if let Some(name_node) = node.child_by_field_id(ctx.ids.f_name) {
                let tp_name = ctx.text(name_node).trim();
                let bound_node = node
                    .child_by_field_id(ctx.ids.f_constraint)
                    .or_else(|| node.child_by_field_id(ctx.ids.f_value));
                if is_ident(tp_name) {
                    if let Some(bn) = bound_node {
                        let raw = ctx.text(bn).trim();
                        let stripped = raw
                            .strip_prefix("extends")
                            .unwrap_or(raw)
                            .trim()
                            .trim_start_matches('=')
                            .trim();
                        let bty = clean_type_name(stripped);
                        if !bty.is_empty() && bty != tp_name {
                            ctx.bind_local(tp_name, bty);
                        }
                    }
                }
            }
        }
        // JS/TS: `const svc = new AuthService()`, `const svc: AuthService = ...`,
        // nested local functions (`@fn:<qname>`), or local object literal `const mock = { ping: () => 5 }`
        (Language::TypeScript | Language::Tsx | Language::JavaScript, "variable_declarator") => {
            if let Some((fn_name, qname)) = ts_nested_fn_info(node, ctx) {
                ctx.bind_local(fn_name, format!("@fn:{}", qname));
                return;
            }
            // Destructuring declarators (`const { mutate: del } = useX()`, `const [v, setV] = useState()`),
            // in functions and at module level. Names loaded from `require(...)` / `await import(...)`
            // stay unbound so they keep resolving through the import / global tiers.
            if let Some(pat) = node
                .child_by_field_id(ctx.ids.f_name)
                .filter(|n| is_ts_destructuring_pattern(*n))
            {
                let from_module_load = node
                    .child_by_field_id(ctx.ids.f_value)
                    .map(|v| ts_is_module_load_value(v, ctx))
                    .unwrap_or(false);
                if !from_module_load {
                    let hint = node
                        .child_by_field_id(ctx.ids.f_value)
                        .and_then(|v| ts_destructure_source_fn(v, ctx));
                    bind_ts_pattern_from(pat, TsPatternSource::Value, hint.as_deref(), ctx);
                }
                return;
            }
            let var_name = match node.child_by_field_id(ctx.ids.f_name) {
                Some(n) if ctx.kind_of(n) == "identifier" => ctx.text(n),
                _ => return,
            };
            let val_node = node.child_by_field_id(ctx.ids.f_value);
            if let Some(val) = val_node {
                if ctx.active_fn_stack.is_empty() && ctx.kind_of(val) == "call_expression" {
                    // Capture `const Menu = Object.assign(MenuBase, { Item: MenuItem, Trigger })`
                    if let Some(fn_node) = val.child_by_field_id(ctx.ids.f_function) {
                        if ctx.text(fn_node).trim() == "Object.assign" {
                            if let Some(args) = val.child_by_field_id(ctx.ids.f_arguments) {
                                let mut ac = args.walk();
                                for arg in args.named_children(&mut ac) {
                                    if ctx.kind_of(arg) == "object" {
                                        let mut oc = arg.walk();
                                        for ch in arg.named_children(&mut oc) {
                                            match ctx.kind_of(ch) {
                                                "pair" => {
                                                    if let (Some(k), Some(v)) = (
                                                        ch.child_by_field_id(ctx.ids.f_key),
                                                        ch.child_by_field_id(ctx.ids.f_value),
                                                    ) {
                                                        let kn = ctx.text(k).trim();
                                                        if ctx.kind_of(v) == "identifier" && is_ident(kn) {
                                                            let vn = ctx.text(v).trim();
                                                            if is_ident(vn) {
                                                                ctx.local_bindings.push((
                                                                    format!("@member:{}", var_name),
                                                                    kn.to_string(),
                                                                    vn.to_string(),
                                                                ));
                                                            }
                                                        }
                                                    }
                                                }
                                                "shorthand_property_identifier" => {
                                                    let sn = ctx.text(ch).trim();
                                                    if is_ident(sn) {
                                                        ctx.local_bindings.push((
                                                            format!("@member:{}", var_name),
                                                            sn.to_string(),
                                                            sn.to_string(),
                                                        ));
                                                    }
                                                }
                                                _ => {}
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                if let Some(object) = js_object_in(val, ctx) {
                    // The name that its functions have (`js_member_qname`).
                    let name = match ctx.active_fn_stack.last() {
                        Some(function) => format!("{function}::{var_name}"),
                        None => ctx.qualify(var_name),
                    };
                    let bind = ts_object_type(object, false, ctx).map_or_else(|| format!("{JS_OBJECT}{name}"), |ty| format!("{TS_OBJECT}{ty}:{name}"));
                    ctx.bind_local(var_name, bind);
                    return;
                }
            }
            if let Some(ty) = node.child_by_field_id(ctx.ids.f_type) {
                let mut t = ts_type_name(ty, ctx);
                // `const inject: App["inject"] = (..args) => ..` is this function.
                if t.starts_with(VALUE_PATH) && val_node.is_some_and(|val| js_is_function_value(val, ctx)) {
                    t = clean_type_name(ctx.text(ty).trim_start_matches(':'));
                }
                if !t.is_empty() {
                    if let Some(bound) = ctx.lookup_local_type(&t).filter(|b| !b.starts_with('@')) {
                        t = bound;
                    }
                    ctx.bind_local(var_name, t);
                    return;
                }
            }
            if let Some(val) = val_node {
                if let Some(t) = extract_js_rhs_type(val, ctx) {
                    ctx.bind_local(var_name, t);
                    return;
                }
                // `const env = server.environments.ssr` with `server: ViteDevServer`: a property value
                // of a typed object, whose own type is unknown. Recorded so method calls on it never
                // fall back to guessing a same-named method from the imported files.
                if !ctx.active_fn_stack.is_empty() && ctx.kind_of(val) == "member_expression" {
                    let mut root = val;
                    while ctx.kind_of(root) == "member_expression" {
                        match root.child_by_field_id(ctx.ids.f_object) {
                            Some(o) => root = o,
                            None => break,
                        }
                    }
                    if ctx.kind_of(root) == "identifier" {
                        let rname = ctx.text(root).trim();
                        let root_ty = ctx
                            .lookup_local_type(rname)
                            .or_else(|| {
                                ctx.local_binding_index
                                    .get("<module>")
                                    .and_then(|m| m.get(rname))
                                    .map(|&i| ctx.local_bindings[i].2.clone())
                            })
                            .filter(|t| !t.starts_with('@') && t.chars().next().is_some_and(|c| c.is_ascii_uppercase()));
                        if let Some(t) = root_ty {
                            ctx.bind_local(var_name, format!("@member:{}", t));
                            return;
                        }
                    }
                }
                // `const app = createApp()`, `const { app } = this;`
                if !ts_is_module_load_value(val, ctx) && matches!(ctx.kind_of(val), "call_expression" | "member_expression" | "subscript_expression" | "await_expression") {
                    if let Some(ty) = value_type(val, ctx) {
                        ctx.bind_local(var_name, ty);
                        return;
                    }
                }
                // `const current = first`
                if let Some(ty) = (ctx.kind_of(val) == "identifier").then(|| ctx.lookup_local_type(ctx.text(val))).flatten() {
                    if !ty.starts_with('@') && ctx.js_block_lines().is_some() | !ctx.active_fn_stack.is_empty() {
                        ctx.bind_local(var_name, ty);
                        return;
                    }
                }
                // `const draw = canvas.draw` still leads to `draw`, and so does a loaded module. A function
                // outside of all indexed ones is indexed.
                let is_same_name = ctx.text(val).trim_end().rsplit('.').next() == Some(var_name);
                let is_loose = ctx.active_fn_stack.is_empty();
                if is_loose && js_is_function_value(val, ctx) {
                    ctx.bind_js_symbol(var_name);
                } else if !is_same_name && !ts_is_module_load_value(val, ctx) && (!is_loose || ctx.js_block_lines().is_some()) {
                    ctx.bind_local(var_name, "@local".to_string());
                }
            } else {
                let lines = ctx.js_block_lines();
                let own = ctx.fn_nodes.last().map(|(_, lines)| *lines);
                ctx.js_untyped.push((var_name, lines.or(own).unwrap_or(WHOLE_FUNCTION), lines));
            }
        }
        // JS/TS nested `function f() {}` declaration binding in enclosing scope
        (
            Language::TypeScript | Language::Tsx | Language::JavaScript,
            "function_declaration" | "generator_function_declaration",
        ) => {
            if let Some((fn_name, qname)) = ts_nested_fn_info(node, ctx) {
                ctx.bind_local(fn_name, format!("@fn:{}", qname));
            } else if let Some(name) = node.child_by_field_id(ctx.ids.f_name) {
                ctx.bind_js_symbol(ctx.text(name).trim());
            }
        }
        // TS/JS object literal re-assignment (`let mock; mock = { findAll: () => [] }`)
        // AND compound component property assignment (`Menu.Item = MenuItem;`)
        (Language::TypeScript | Language::Tsx | Language::JavaScript, "assignment_expression") => {
            if let (Some(lhs), Some(rhs)) = (
                node.child_by_field_id(ctx.ids.f_left),
                node.child_by_field_id(ctx.ids.f_right),
            ) {
                if ctx.kind_of(lhs) == "identifier" && ctx.kind_of(rhs) == "object" {
                    // `body = { .. }` says nothing of `body` before it, nor where another type is known.
                    let var_name = ctx.text(lhs).trim();
                    let known = ctx.lookup_local_type(var_name);
                    if is_ident(var_name) && matches!(known.as_deref(), None | Some("@local" | "any" | "unknown")) {
                        let line = node.start_position().row + 1;
                        let mut declared = ctx.js_untyped.iter().rev();
                        let declared = declared.find(|(name, (from, to), _)| *name == var_name && (*from..=*to).contains(&line));
                        let lines = declared.map_or_else(
                            || Some((line, ctx.js_block_lines().map_or(WHOLE_FUNCTION.1, |(_, to)| to))),
                            |(_, _, lines)| *lines,
                        );
                        ctx.bind_js_local(var_name, "@obj".to_string(), lines);
                    }
                } else if ctx.active_fn_stack.is_empty()
                    && ctx.kind_of(lhs) == "member_expression"
                    && ctx.kind_of(rhs) == "identifier"
                {
                    if let (Some(obj), Some(prop)) = (
                        lhs.child_by_field_id(ctx.ids.f_object),
                        lhs.child_by_field_id(ctx.ids.f_property),
                    ) {
                        let obj_name = ctx.text(obj).trim();
                        let prop_name = ctx.text(prop).trim();
                        let rhs_name = ctx.text(rhs).trim();
                        if is_ident(obj_name) && is_ident(prop_name) && is_ident(rhs_name) {
                            ctx.local_bindings.push((
                                format!("@member:{}", obj_name),
                                prop_name.to_string(),
                                rhs_name.to_string(),
                            ));
                        }
                    }
                }
            }
        }
        // TS/JS typed & untyped parameters (skip overload/interface signatures outside callable bodies!)
        (
            Language::TypeScript | Language::Tsx | Language::JavaScript,
            "required_parameter" | "optional_parameter",
        ) => {
            let in_callable_owner = ctx
                .parent_of(node)
                .and_then(|fp| ctx.parent_of(fp))
                .map(|owner| {
                    matches!(
                        ctx.kind_of(owner),
                        "arrow_function"
                            | "function_expression"
                            | "function_declaration"
                            | "generator_function_declaration"
                            | "method_definition"
                    )
                })
                .unwrap_or(!ctx.active_fn_stack.is_empty());
            if !in_callable_owner {
                return;
            }
            if let Some((var, mut ty)) = extract_ts_param_name_and_type(node, ctx) {
                if let Some(bound) = ctx.lookup_local_type(&ty).filter(|b| !b.starts_with('@')) {
                    ty = bound;
                }
                ctx.bind_local(&var, ty);
            } else if let Some(pat) = node.child_by_field_id(ctx.ids.f_pattern) {
                if ctx.kind_of(pat) == "identifier" {
                    let var = ctx.text(pat).trim();
                    if is_ident(var) {
                        ctx.bind_local(var, "@local".to_string());
                    }
                } else if !ctx
                    .parent_of(node)
                    .map(|fp| ts_params_receive_module(fp, ctx))
                    .unwrap_or(false)
                {
                    // `({ newId }: Props)`, `([a, b])`, `(...rest)`: values come from the caller.
                    bind_ts_pattern(pat, TsPatternSource::Param, ctx);
                }
            }
        }
        // JS parameters (`function f(a, { onDone }) {}`, `([a, b]) => ...`): the JS grammar has no
        // `required_parameter` wrapper. `target = new Vector3()` suggests the type of `target`, and a
        // parameter `CodeMirror` is mostly the class of that name.
        (Language::JavaScript, "formal_parameters") => {
            if ts_params_receive_module(node, ctx) {
                return;
            }
            let mut c = node.walk();
            let params: Vec<Node<'t>> = node.named_children(&mut c).collect();
            for p in params {
                let pat = match ctx.kind_of(p) {
                    "assignment_pattern" => p.child_by_field_id(ctx.ids.f_left),
                    "rest_pattern" => p.named_child(0),
                    _ => Some(p),
                };
                if pat.map(is_ts_destructuring_pattern).unwrap_or(false) {
                    bind_ts_pattern(p, TsPatternSource::Param, ctx);
                } else if let Some(name) = pat.filter(|pat| ctx.kind_of(*pat) == "identifier") {
                    let ty = p.child_by_field_id(ctx.ids.f_right).and_then(|default| extract_js_rhs_type(default, ctx));
                    let name = ctx.text(name).trim();
                    let ty = ty.or_else(|| name.starts_with(|c: char| c.is_ascii_uppercase()).then(|| name.to_string()));
                    ctx.bind_local(name, ty.map_or("@local".to_string(), |ty| format!("{JS_LIKELY}{ty}")));
                }
            }
        }
        // TS/JS `catch (err)` / `catch ({ message })`
        (Language::TypeScript | Language::Tsx | Language::JavaScript, "catch_clause") => {
            if let Some(param) = node.child_by_field_id(ctx.ids.f_parameter) {
                bind_ts_pattern(param, TsPatternSource::Local, ctx);
            }
        }
        // TS/JS `for (const guard of guards)` -> propagate element type from typed array/iterable `guards`
        (Language::TypeScript | Language::Tsx | Language::JavaScript, "for_in_statement") => {
            let mut is_for_of = false;
            let mut cursor = node.walk();
            for ch in node.children(&mut cursor) {
                if ctx.text(ch).trim() == "of" {
                    is_for_of = true;
                    break;
                }
            }
            if !is_for_of {
                return;
            }
            let Some(lhs) = node.child_by_field_id(ctx.ids.f_left) else {
                return;
            };
            // `for (const { itemValue } of items)` / `for (const [k, v] of entries)`: element locals
            if is_ts_destructuring_pattern(lhs) {
                return bind_ts_pattern(lhs, TsPatternSource::Local, ctx);
            }
            let Some(rhs) = node.child_by_field_id(ctx.ids.f_right) else {
                return;
            };
            let var_name = if ctx.kind_of(lhs) == "identifier" {
                ctx.text(lhs).trim()
            } else {
                lhs.named_child(0)
                    .filter(|n| ctx.kind_of(n) == "identifier")
                    .map(|n| ctx.text(n).trim())
                    .unwrap_or("")
            };
            if !is_ident(var_name) {
                return;
            }
            let rhs_raw = ctx.text(rhs).trim();
            let rhs_ident = clean_receiver(rhs_raw);
            if !is_ident(&rhs_ident) {
                return;
            }
            let elem_ty = ctx
                .lookup_local_type(&rhs_ident)
                .filter(|t| !t.starts_with('@'))
                .or_else(|| {
                    let owner = ctx.scope_stack.last()?;
                    ctx.field_types
                        .iter()
                        .rev()
                        .find(|(o, f, _)| o == owner && f == &rhs_ident)
                        .map(|(_, _, ty)| ty.clone())
                });
            if let Some(ty) = elem_ty {
                ctx.bind_local(var_name, ty);
            }
        }
        // TS/JS single-identifier arrow parameter (`new Promise(resolve => resolve(1))`)
        (Language::TypeScript | Language::Tsx | Language::JavaScript, "arrow_function") => {
            if let Some(param) = node.child_by_field_id(ctx.ids.f_parameter) {
                if ctx.kind_of(param) == "identifier" {
                    let var = ctx.text(param).trim();
                    if is_ident(var) {
                        ctx.bind_local(var, "@local".to_string());
                    }
                }
            }
            let body = node.child_by_field_id(ctx.ids.f_body).filter(|body| ctx.kind_of(*body) != "statement_block");
            if body.is_some() {
                record_returned(body, ctx);
            }
        }
        (Language::TypeScript | Language::Tsx | Language::JavaScript | Language::Python, "return_statement") => {
            record_returned(node.named_child(0), ctx);
        }
        // Python untyped default parameter (`def __init__(self, highlighter=ReprHighlighter())`)
        (Language::Python, "default_parameter") => {
            if ctx.active_fn_stack.is_empty() {
                return;
            }
            if let (Some(n), Some(v)) = (
                node.child_by_field_id(ctx.ids.f_name),
                node.child_by_field_id(ctx.ids.f_value),
            ) {
                let var = ctx.text(n).trim();
                if is_ident(var) {
                    if let Some(ctor) = extract_py_ctor_type(v, ctx) {
                        ctx.bind_local(var, ctor);
                    }
                }
            }
        }
        (Language::CSharp, "parameter" | "catch_declaration") => {
            if let (Some(tn), Some(nn)) = (
                node.child_by_field_id(ctx.ids.f_type),
                node.child_by_field_id(ctx.ids.f_name),
            ) {
                ctx.bind_csharp_local(ctx.text(nn).trim(), &ctx.csharp_type_at(ctx.text(tn), node), node);
            }
        }
        // `x is Foo foo`, `case Foo foo:`, `TryGet(key, out Foo foo)`
        (Language::CSharp, "declaration_pattern" | "recursive_pattern" | "declaration_expression") => {
            if let Some(name) = node.child_by_field_id(ctx.ids.f_name).filter(|name| ctx.kind_of(*name) == "identifier") {
                let ty = node.child_by_field_id(ctx.ids.f_type).map_or("var", |ty| ctx.text(ty).trim());
                let ty = if ty == "var" { csharp_out_value(node, ctx) } else { ctx.csharp_type(ty) };
                ctx.bind_csharp_local(ctx.text(name).trim(), &ty, node);
            }
        }
        // Rust / Python / Go typed parameters (`svc: AuthService`, `req: HttpRequest = None`)
        (_, "parameter" | "typed_parameter" | "typed_default_parameter") => {
            if ctx.active_fn_stack.is_empty() {
                return;
            }
            let txt = ctx.text(node);
            if let Some((lhs, rhs)) = txt.split_once(':') {
                let var = lhs
                    .trim()
                    .trim_start_lit("mut ")
                    .trim_end_matches('?')
                    .trim();
                let ty = rhs.split('=').next().unwrap_or(rhs);
                // Swift `func load(for package: Package)`: the label comes before the name.
                let (var, ty) = if ctx.language == Language::Swift {
                    (var.split_whitespace().last().unwrap_or(var), without_metatype(ty))
                } else {
                    (var, ty)
                };
                let mut ty = match ctx.language {
                    Language::Swift => swift_type_name(ty),
                    Language::Rust => rust_local_type(ty, ctx),
                    Language::Kotlin => kotlin_param_type(node, ctx),
                    _ => clean_type_name(ty),
                };
                if ctx.language == Language::Python
                    && kind == "typed_default_parameter"
                    && (matches!(ty.as_str(), "Callable" | "Any" | "object" | "Optional")
                        || ty.ends_with("Type")
                        || ty.ends_with("Callable")
                        || ty.ends_with("Callback"))
                {
                    if let Some(val_node) = node.child_by_field_id(ctx.ids.f_value) {
                        if let Some(ctor) = extract_py_ctor_type(val_node, ctx) {
                            ty = ctor;
                        }
                    }
                }
                if ctx.language == Language::Python && is_no_python_type(&ty) {
                    return;
                }
                ctx.bind_local(var, ty);
            }
        }
        // Python `with Client(...) as client:` / `async with httpx.AsyncClient(...) as client:`
        (Language::Python, "as_pattern") => {
            if let Some(target) = node.child_by_field_id(ctx.ids.f_alias) {
                let var = ctx.text(target).trim();
                if is_ident(var) {
                    if let Some(expr) = node.named_child(0) {
                        if expr.id() != target.id() {
                            if let Some(t) = extract_py_rhs_binding(expr, ctx) {
                                ctx.bind_local(var, t);
                            }
                        }
                    }
                }
            }
        }
        // Python typed assignments & constructor bindings (`apps = Apps(...)`, `x: Foo = ...`, `q = Query(...)`)
        (Language::Python, "assignment") => {
            let Some(lhs) = node.child_by_field_id(ctx.ids.f_left) else {
                return;
            };
            // `obj = Empty(); obj.__class__ = self.__class__`
            if let Some(var) = ctx.text(lhs).strip_suffix(".__class__").filter(|var| is_ident(var) && *var != "self") {
                let class = node.child_by_field_id(ctx.ids.f_right).map_or("", |class| ctx.text(class));
                let name = class.rsplit('.').next().unwrap_or(class);
                if class == "self.__class__" {
                    ctx.bind_local(var, format!("{VALUE_PATH}self"));
                } else if is_ident(name) && name.starts_with(|c: char| c.is_ascii_uppercase()) {
                    ctx.bind_local(var, name.to_string());
                }
                return;
            }
            if ctx.kind_of(lhs) != "identifier" {
                return;
            }
            let var = ctx.text(lhs).trim();
            if !is_ident(var) {
                return;
            }
            let ann_ty = node.child_by_field_id(ctx.ids.f_type).and_then(|ty| python_type(ty, ctx));
            // `def record(..)` and then, in an `if`, `record = xml.add`: it can be either.
            let function = ctx.active_fn_stack.last();
            let is_function = function.is_some_and(|function| {
                let of_function = |s: &&ParsedSymbol| s.qualified_name.strip_prefix(function.as_str()).is_some_and(|rest| rest.starts_with("::"));
                ctx.symbols.iter().rev().take_while(of_function).any(|s| s.name == var && s.qualified_name.len() == function.len() + 2 + var.len())
            });
            if is_function {
                return;
            }
            let rhs_ty = node
                .child_by_field_id(ctx.ids.f_right)
                .and_then(|rhs| extract_py_rhs_binding(rhs, ctx));
            let is_alias_ann = |t: &str| {
                matches!(t, "Callable" | "Any" | "object" | "Optional")
                    || t.ends_with("Type")
                    || t.ends_with("Callable")
                    || t.ends_with("Callback")
            };
            match (ann_ty, rhs_ty) {
                (Some(a), Some(r)) if is_alias_ann(&a) => ctx.bind_local(var, r),
                (Some(a), _) => ctx.bind_local(var, a),
                (None, Some(r)) => ctx.bind_local(var, r),
                (None, None) => {}
            }
        }
        // Rust `let svc: AuthService = ...`, `let svc = crate::AuthService::new()`,
        // `let Ok(svc) = Arc::new(AuthService::open(&p))`, `let svc = AuthService { ... }`
        (Language::Rust, "closure_parameters") => {
            let ty = rust_closure_value(node, ctx);
            let mut cursor = node.walk();
            let patterns: Vec<Node> = node.named_children(&mut cursor).collect();
            for pattern in patterns {
                match ctx.kind_of(pattern) {
                    "parameter" => ctx.bind_rust_pattern(pattern),
                    _ => bind_rust_value(pattern, ty.clone(), ctx),
                }
            }
        }
        (Language::Rust, "for_expression") => {
            if let Some(pattern) = node.child_by_field_id(ctx.ids.f_pattern) {
                let list = node.child_by_field_id(ctx.ids.f_value);
                let element = list.and_then(|list| value_path(list, ctx)).and_then(|path| path_binding(path + ".iter().next()", ctx));
                bind_rust_value(pattern, element, ctx);
            }
        }
        // `match x { Some(x) => .. }`
        (Language::Rust, "match_pattern") => {
            let Some(pattern) = node.named_child(0) else { return };
            let matched = ctx.ancestors.iter().rev().find(|(outer, ..)| ctx.kind_of(*outer) == "match_expression");
            let value = matched.and_then(|(outer, ..)| outer.child_by_field_id(ctx.ids.f_value));
            let ty = value.and_then(|value| value_type(value, ctx));
            bind_rust_value(pattern, ty, ctx);
        }
        (Language::Rust, "let_declaration" | "let_condition") => {
            if let Some(pat) = node.child_by_field_id(ctx.ids.f_pattern) {
                let var = rust_unwrapped(ctx.text(pat));
                if !is_ident(var) {
                    let written = node.child_by_field_id(ctx.ids.f_type).map(|ty| rust_local_type(ctx.text(ty), ctx));
                    let value = node.child_by_field_id(ctx.ids.f_value);
                    let ty = written.filter(|ty| !ty.is_empty()).or_else(|| value.and_then(|value| value_type(value, ctx)));
                    bind_rust_value(pat, ty, ctx);
                    return;
                }
                if let Some(ty) = node.child_by_field_id(ctx.ids.f_type) {
                    let t = rust_local_type(ctx.text(ty), ctx);
                    if !t.is_empty() {
                        ctx.bind_local(var, t);
                        return;
                    }
                }
                if let Some(val) = node.child_by_field_id(ctx.ids.f_value) {
                    if let Some(ty) = value_type(val, ctx) {
                        ctx.bind_local(var, ty);
                        return;
                    }
                    // A `match`, `if`, block, loop or closure value has the type of its arms or
                    // body, not of the first path in its text (`match self.ignore {
                    // RootIgnore::Unloaded(ref i) => i.clone(), .. }` is not a `RootIgnore`).
                    if ctx.kind_of(val) == "closure_expression" {
                        // `let f = |c: Execs| -> Execs { .. }`: `f(x).run()` is a call on an
                        // `Execs`, so the declared return type types the name.
                        let ret = val
                            .child_by_field_id(ctx.ids.f_return_type)
                            .map(|t| rust_local_type(ctx.text(t), ctx))
                            .filter(|t| !t.is_empty());
                        let ret = ret.or_else(|| rust_arm_type(val.child_by_field_id(ctx.ids.f_body)?, ctx, 1));
                        ctx.bind_local(var, ret.unwrap_or_else(|| "@local".to_string()));
                        return;
                    }
                    if matches!(
                        ctx.kind_of(val),
                        "match_expression"
                            | "if_expression"
                            | "block"
                            | "unsafe_block"
                            | "async_block"
                            | "loop_expression"
                    ) {
                        // `let summary = match pair { Some(p) => summary.with(p), None => summary }`
                        // rebinds the name to a value of its own type: keep the earlier binding
                        // (a `summary: Summary` parameter types the calls before and after).
                        let keeps_type = ctx
                            .lookup_local_type(var)
                            .is_some_and(|t| !t.starts_with('@'))
                            && rust_value_yields_var(val, var, ctx, 0);
                        if !keeps_type {
                            ctx.bind_local(var, "@local".to_string());
                        }
                        return;
                    }
                }
                ctx.bind_local(var, String::new());
            }
        }
        // Go function/method parameters (`r *http.Request, store *Store`)
        (Language::Go, "parameter_declaration" | "variadic_parameter_declaration") => {
            // The names in a type are none: `emit func(labels Labels) error`.
            let of = ctx.parent_of(node).and_then(|list| ctx.parent_of(list));
            if !ctx.is_among_locals() || of.is_some_and(|of| matches!(ctx.kind_of(of), "function_type" | "method_elem")) {
                return;
            }
            if let Some(t) = node.child_by_field_id(ctx.ids.f_type) {
                let mut fty = written_type(ctx.text(t));
                if kind == "variadic_parameter_declaration" && !fty.is_empty() {
                    fty.insert_str(0, "[]");
                }
                if let Some(fid) = std::num::NonZeroU16::new(ctx.ids.f_name) {
                    let mut cursor = node.walk();
                    for ch in node.children_by_field_id(fid, &mut cursor) {
                        ctx.bind_local(ctx.text(ch).trim(), fty.clone());
                    }
                }
            }
        }
        // Go `var srv *Server` or `var srv = NewServer()`
        (Language::Go, "var_spec") => {
            let declared = node.child_by_field_id(ctx.ids.f_type).map(|ty| written_type(ctx.text(ty))).filter(|ty| !ty.is_empty());
            let mut cursor = node.walk();
            let names: Vec<Node> = node.children_by_field_name("name", &mut cursor).filter(|name| ctx.kind_of(*name) == "identifier").collect();
            for (at, name) in names.into_iter().enumerate() {
                let value = || go_assigned(node.child_by_field_id(ctx.ids.f_value)?, at, ctx);
                let ty = declared.clone().or_else(value).unwrap_or_default();
                ctx.bind_local(ctx.text(name).trim(), ty);
            }
        }
        // `const ( Low Level = iota; High )`
        (Language::Go, "const_spec") => {
            let of = |spec: Node<'t>| {
                let value = || go_value(spec.child_by_field_id(ctx.ids.f_value)?.named_child(0)?, ctx).filter(|ty| !ty.starts_with("@field:"));
                spec.child_by_field_id(ctx.ids.f_type).map(|ty| written_type(ctx.text(ty))).or_else(value)
            };
            let mut spec = node;
            while let Some(before) = spec.prev_named_sibling().filter(|_| spec.child_by_field_id(ctx.ids.f_value).is_none()) {
                spec = before;
            }
            let Some(ty) = of(spec).filter(|ty| !ty.is_empty()) else { return };
            let mut cursor = node.walk();
            let names: Vec<Node> = node.children_by_field_name("name", &mut cursor).filter(|name| ctx.kind_of(*name) == "identifier").collect();
            for name in names {
                ctx.bind_local(ctx.text(name).trim(), ty.clone());
            }
        }
        // `for i, x := range list`
        (Language::Go, "range_clause") => {
            let Some(names) = node.child_by_field_id(ctx.ids.f_left) else { return };
            if !node.child(1).is_some_and(|sign| ctx.text(sign) == ":=") {
                return;
            }
            let Some(list) = node.child_by_field_id(ctx.ids.f_right) else { return };
            let iterated = go_iterated(list, ctx);
            let of_first = if iterated.is_some() { "[]" } else { "<-" };
            let list = iterated.or_else(|| go_value(list, ctx));
            let mut cursor = names.walk();
            for (at, name) in names.named_children(&mut cursor).enumerate() {
                // The first name has a value only for a channel and for an iterator.
                let ty = list.clone().and_then(|list| go_step(list, if at == 0 { of_first } else { "[]" }));
                ctx.bind_local(ctx.text(name).trim(), ty.unwrap_or_default());
            }
        }
        // `switch x := x.(type) { case *Foo: .. }`
        (Language::Go, "type_switch_statement" | "type_case") => {
            let switch = if kind == "type_case" { ctx.parent_of(node) } else { Some(node) };
            let Some(name) = switch.and_then(|switch| switch.child_by_field_id(ctx.ids.f_alias)) else { return };
            let mut cursor = node.walk();
            let types = std::num::NonZeroU16::new(ctx.ids.f_type).filter(|_| kind == "type_case");
            let types: Vec<Node> = types.map_or(Vec::new(), |field| node.children_by_field_id(field, &mut cursor).collect());
            let ty = match types.as_slice() {
                [ty] => written_type(ctx.text(*ty)),
                _ => switch.and_then(|switch| go_value(switch.child_by_field_id(ctx.ids.f_value)?, ctx)).unwrap_or_default(),
            };
            ctx.bind_local(ctx.text(name).trim(), ty);
        }
        // Go short var declaration: `srv := NewServer()`, `cfg := &Config{}`, `db, err := Open()`, `case event := <-events:`
        (Language::Go, "short_var_declaration" | "receive_statement") => {
            if let (Some(lhs), Some(rhs)) = (
                node.child_by_field_id(ctx.ids.f_left),
                node.child_by_field_id(ctx.ids.f_right),
            ) {
                let mut cursor = lhs.walk();
                for (at, name) in lhs.named_children(&mut cursor).enumerate() {
                    let name = ctx.text(name).trim();
                    // `file, err := Open()`: these are mostly an `error` and a `bool`.
                    let is_plain = at > 0 && matches!(name, "err" | "ok");
                    let ty = if is_plain { None } else { go_assigned(rhs, at, ctx) };
                    ctx.bind_local(name, ty.unwrap_or_default());
                }
            }
        }
        // Java local variables, parameters, enhanced-for, and catch bindings (AST-based)
        (Language::Java, "local_variable_declaration") => {
            if let Some(ty_node) = node.child_by_field_id(ctx.ids.f_type) {
                let raw_ty = ctx.text(ty_node).trim();
                let explicit_ty = ctx.java_type(ty_node);
                let mut cur = node.walk();
                for ch in node.named_children(&mut cur) {
                    if ctx.kind_of(ch) == "variable_declarator" {
                        if let Some(vn) = ch.child_by_field_id(ctx.ids.f_name) {
                            let var = ctx.text(vn).trim();
                            if is_ident(var) {
                                let eff = if !explicit_ty.is_empty() {
                                    explicit_ty.clone()
                                } else if raw_ty == "var" {
                                    ch.child_by_field_id(ctx.ids.f_value)
                                        .and_then(|v| infer_java_rhs_type(v, ctx))
                                        .unwrap_or_default()
                                } else {
                                    String::new()
                                };
                                let shown = if raw_ty == "var" { eff.as_str() } else { raw_ty };
                                let dims = java_declared_dims(ch, ctx);
                                ctx.note_java_local(var, shown, dims, node, ctx.parent_of(node));
                                ctx.bind_local(var, eff);
                            }
                        }
                    }
                }
            }
        }
        // `<T extends Runnable & Closeable>`
        (Language::Java, "type_parameters") => {
            let Some(outer) = ctx.parent_of(node) else { return };
            ctx.java_type_vars.retain(|(_, _, end)| *end > node.start_byte());
            let mut cursor = node.walk();
            for var in node.named_children(&mut cursor) {
                let mut cursor = var.walk();
                let parts: Vec<Node> = var.named_children(&mut cursor).collect();
                let name = parts.iter().find(|n| matches!(ctx.kind_of(**n), "type_identifier" | "identifier"));
                let bound = parts.iter().find(|n| ctx.kind_of(**n) == "type_bound");
                let (Some(name), Some(bound)) = (name, bound) else { continue };
                let mut cursor = bound.walk();
                let types: Vec<String> = bound.named_children(&mut cursor).map(|ty| ctx.java_type(ty)).filter(|ty| !ty.is_empty()).collect();
                ctx.java_type_vars.push((ctx.text(*name), types.join("&"), outer.end_byte()));
            }
        }
        // Fields give argument hints everywhere in their class, before their declaration too.
        (Language::Java, "class_body" | "interface_body" | "enum_body_declarations") => {
            let mut cur = node.walk();
            for field in node.named_children(&mut cur) {
                if !matches!(ctx.kind_of(field), "field_declaration" | "constant_declaration") {
                    continue;
                }
                let Some(ty) = field.child_by_field_id(ctx.ids.f_type) else { continue };
                let mut c2 = field.walk();
                for d in field.children_by_field_name("declarator", &mut c2) {
                    if let Some(nn) = d.child_by_field_id(ctx.ids.f_name) {
                        let dims = java_declared_dims(d, ctx);
                        ctx.note_java_local(ctx.text(nn).trim(), ctx.text(ty), dims, node, Some(node));
                    }
                }
            }
        }
        // `try (InputStream in = ..)`
        (Language::Java, "resource") => {
            if let (Some(tn), Some(nn)) = (
                node.child_by_field_id(ctx.ids.f_type),
                node.child_by_field_id(ctx.ids.f_name),
            ) {
                let scope = ctx.parent_of(node).and_then(|p| ctx.parent_of(p));
                ctx.note_java_local(ctx.text(nn).trim(), ctx.text(tn), 0, node, scope);
                ctx.bind_local(ctx.text(nn).trim(), ctx.java_type(tn));
            }
        }
        (Language::Java, "formal_parameter" | "enhanced_for_statement") => {
            if let (Some(tn), Some(nn)) = (
                node.child_by_field_id(ctx.ids.f_type),
                node.child_by_field_id(ctx.ids.f_name),
            ) {
                let ty = ctx.java_type(tn);
                let var = ctx.text(nn).trim();
                let scope = if ctx.kind_of(node) == "formal_parameter" {
                    ctx.parent_of(node).and_then(|p| ctx.parent_of(p))
                } else {
                    Some(node)
                };
                ctx.note_java_local(var, ctx.text(tn), java_declared_dims(node, ctx), node, scope);
                ctx.bind_local(var, ty);
            }
        }
        (Language::Java, "spread_parameter") => {
            let mut raw_ty = "";
            let mut ty = String::new();
            let mut var = "";
            let mut cur = node.walk();
            for ch in node.named_children(&mut cur) {
                let ck = ctx.kind_of(ch);
                if ck == "variable_declarator" {
                    if let Some(nn) = ch.child_by_field_id(ctx.ids.f_name) {
                        var = ctx.text(nn).trim();
                    }
                } else if raw_ty.is_empty() && ck != "modifiers" {
                    raw_ty = ctx.text(ch);
                    ty = ctx.java_type(ch);
                }
            }
            let scope = ctx.parent_of(node).and_then(|p| ctx.parent_of(p));
            ctx.note_java_local(var, raw_ty, 1, node, scope);
            ctx.bind_local(var, ty);
        }
        // `x -> ..`, `(a, b) -> ..`, `other instanceof Range range`
        (Language::Java, "lambda_expression") => {
            let Some(names) = node.child_by_field_id(ctx.ids.f_parameters) else { return };
            let mut cursor = names.walk();
            let names = [names].into_iter().chain(names.named_children(&mut cursor)).collect::<Vec<_>>();
            for name in names {
                if ctx.kind_of(name) == "identifier" {
                    ctx.bind_local(ctx.text(name).trim(), String::new());
                }
            }
        }
        (Language::Java, "instanceof_expression") => {
            if let (Some(ty), Some(name)) = (node.child_by_field_id(ctx.ids.f_right), node.child_by_field_id(ctx.ids.f_name)) {
                ctx.bind_local(ctx.text(name).trim(), ctx.java_type(ty));
            }
        }
        (Language::Java, "catch_formal_parameter") => {
            if let Some(nn) = node.child_by_field_id(ctx.ids.f_name) {
                let var = ctx.text(nn).trim();
                let mut cur = node.walk();
                for ch in node.named_children(&mut cur) {
                    if ctx.kind_of(ch) == "catch_type" {
                        if let Some(first_ty) = ch.named_child(0) {
                            // `catch (A | B e)`: `e` is neither one for sure.
                            let shown = if ch.named_child_count() == 1 { ctx.text(first_ty) } else { "" };
                            ctx.note_java_local(var, shown, 0, node, ctx.parent_of(node));
                            ctx.bind_local(var, java_type_name(ctx.text(first_ty)));
                        }
                        break;
                    }
                }
            }
        }
        // C# local variables (`var x = new T(...)`), parameters, foreach, and catch bindings
        (Language::CSharp, "variable_declaration") => {
            if ctx
                .parent_of(node)
                .is_some_and(|p| matches!(ctx.kind_of(p), "field_declaration" | "event_field_declaration"))
            {
                return;
            }
            if let Some(ty_node) = node.child_by_field_id(ctx.ids.f_type) {
                let raw_ty = ctx.text(ty_node).trim();
                let mut cur = node.walk();
                for ch in node.named_children(&mut cur) {
                    let Some(name) = ch.child_by_field_id(ctx.ids.f_name).filter(|_| ctx.kind_of(ch) == "variable_declarator") else {
                        continue;
                    };
                    let ty = if raw_ty == "var" {
                        ch.named_child(1).map_or_else(|| "@local".to_string(), |value| csharp_value(value, ctx))
                    } else {
                        ctx.csharp_type_at(raw_ty, node)
                    };
                    ctx.bind_csharp_local(ctx.text(name).trim(), &ty, node);
                }
            }
        }
        (Language::CSharp, "foreach_statement") => {
            if let (Some(tn), Some(ln)) = (
                node.child_by_field_id(ctx.ids.f_type),
                node.child_by_field_id(ctx.ids.f_left),
            ) {
                let mut ty = ctx.csharp_type(ctx.text(tn));
                if ctx.text(tn).trim() == "var" {
                    let list = node.child_by_field_id(ctx.ids.f_right).map_or_else(|| "@local".to_string(), |list| csharp_value(list, ctx));
                    ty = if list == "@local" { list } else { format!("@each:{list}") };
                }
                ctx.bind_csharp_local(ctx.text(ln).trim(), &ty, ln);
            }
        }
        // PHP typed parameters, promoted properties, and `$x = new Foo(...)` local assignments
        (Language::Php, "simple_parameter" | "property_promotion_parameter") => {
            if let (Some(tn), Some(nn)) = (
                node.child_by_field_id(ctx.ids.f_type),
                node.child_by_field_id(ctx.ids.f_name),
            ) {
                let ty = clean_php_type_name(ctx.text(tn));
                let var = ctx.text(nn).trim().trim_start_matches('$');
                if !ty.is_empty() && is_ident(var) {
                    ctx.bind_local(var, ty);
                }
            }
        }
        (Language::Php, "assignment_expression") => {
            if let (Some(lhs), Some(rhs)) = (
                node.child_by_field_id(ctx.ids.f_left),
                node.child_by_field_id(ctx.ids.f_right),
            ) {
                if ctx.kind_of(lhs) == "variable_name"
                    && ctx.kind_of(rhs) == "object_creation_expression"
                {
                    let var = ctx.text(lhs).trim().trim_start_matches('$');
                    if let Some(ty) = extract_php_new_type(rhs, ctx) {
                        if is_ident(var) {
                            ctx.bind_local(var, ty);
                        }
                    }
                }
            }
        }
        (Language::Ruby, "method") => ctx.bind_ruby_method(node),
        // Ruby local assignments, method/block/lambda parameters, and `rescue => e`
        (Language::Ruby, "assignment") => {
            if let Some(lhs) = node.child_by_field_id(ctx.ids.f_left) {
                let rhs = node.child_by_field_id(ctx.ids.f_right);
                let rhs_ty = rhs.and_then(|r| extract_ruby_new_type(r, ctx));
                let lk = ctx.kind_of(lhs);
                if ctx.active_fn_stack.is_empty() {
                    note_ruby_locals(lhs, ctx);
                }
                if lk == "identifier" {
                    let var = ctx.text(lhs).trim();
                    if is_ident(var) {
                        if let Some(ty) = rhs_ty {
                            ctx.bind_local(var, ty);
                        } else if !ctx.active_fn_stack.is_empty() {
                            ctx.bind_local(var, "@local".to_string());
                        }
                    }
                } else if lk == "left_assignment_list" && !ctx.active_fn_stack.is_empty() {
                    let mut cur = lhs.walk();
                    for ch in lhs.named_children(&mut cur) {
                        if ctx.kind_of(ch) == "identifier" {
                            let var = ctx.text(ch).trim();
                            if is_ident(var) {
                                ctx.bind_local(var, "@local".to_string());
                            }
                        }
                    }
                }
            }
        }
        (Language::Ruby, "method_parameters" | "block_parameters" | "lambda_parameters") => {
            if ctx.active_fn_stack.is_empty() {
                note_ruby_locals(node, ctx);
                return;
            }
            bind_ruby_params(node, ctx);
        }
        (Language::Ruby, "rescue") => {
            if ctx.active_fn_stack.is_empty() {
                let mut cur = node.walk();
                let var = node.named_children(&mut cur).find(|n| ctx.kind_of(*n) == "exception_variable");
                if let Some(var) = var {
                    note_ruby_locals(var, ctx);
                }
                return;
            }
            let mut exc_ty: Option<String> = None;
            let mut cur = node.walk();
            for ch in node.named_children(&mut cur) {
                let ck = ctx.kind_of(ch);
                if ck == "exceptions" {
                    if let Some(first) = ch.named_child(0) {
                        let t = clean_ruby_const_name(ctx.text(first));
                        if !t.is_empty() {
                            exc_ty = Some(t);
                        }
                    }
                } else if ck == "exception_variable" {
                    if let Some(id_n) = ch.named_child(0) {
                        let var = ctx.text(id_n).trim();
                        if is_ident(var) {
                            ctx.bind_local(var, exc_ty.clone().unwrap_or_else(|| "@local".to_string()));
                        }
                    }
                }
            }
        }
        // Kotlin local properties (`val x: Type`, `val x = Type(...)`) and class parameters
        (Language::Kotlin, "property_declaration") => {
            if ctx.is_among_locals() {
                if let Some((pname, pty)) = extract_kotlin_prop_name_and_type(node, ctx) {
                    // `val path = path ?: return` keeps the type.
                    let value = node.named_child(node.named_child_count().saturating_sub(1) as u32);
                    if !pty.is_empty() || !value.is_some_and(|value| is_value_of(ctx.text(value), &pname)) {
                        let path = value.filter(|value| pty.is_empty() && ctx.kind_of(*value) != "variable_declaration");
                        let path = path.and_then(|value| kotlin_value_path(value, ctx));
                        let path = path.map(|path| with_kotlin_lambdas(path, ctx, ctx.ancestors.len().saturating_sub(1)));
                        ctx.bind_local(&pname, path.map_or(pty, |path| format!("{VALUE_PATH}{path}")));
                    }
                } else {
                    bind_kotlin_names(node, ctx);
                }
            }
        }
        (Language::Kotlin, "for_statement") if ctx.is_among_locals() => bind_kotlin_names(node, ctx),
        (Language::Kotlin, "lambda_parameters") if ctx.is_among_locals() => {
            let mut cursor = node.walk();
            let names = node.named_children(&mut cursor).filter(|part| matches!(ctx.kind_of(*part), "variable_declaration" | "multi_variable_declaration"));
            for (index, part) in names.collect::<Vec<_>>().into_iter().enumerate() {
                if ctx.kind_of(part) == "multi_variable_declaration" {
                    bind_kotlin_names(part, ctx);
                } else if let Some((name, ty)) = extract_kotlin_param_name_and_type(part, ctx) {
                    let path = || kotlin_lambda_path(ctx, ctx.ancestors.len().checked_sub(2)?, &index.to_string());
                    let path = Some(()).filter(|_| ty.is_empty() && part.named_child_count() == 1).and_then(|_| path());
                    ctx.bind_local(&name, path.map_or(ty, |path| format!("{VALUE_PATH}{path}")));
                }
            }
        }
        (Language::Kotlin, "catch_block") if ctx.is_among_locals() => {
            if let Some((name, ty)) = extract_kotlin_param_name_and_type(node, ctx) {
                ctx.bind_local(&name, ty);
            }
        }
        (Language::Kotlin, "when_entry" | "is_expression") if ctx.is_among_locals() => narrow_kotlin_type(node, ctx),
        (Language::Kotlin, "class_parameter") => {
            if let Some((pname, pty)) = extract_kotlin_param_name_and_type(node, ctx).filter(|(name, _)| !kotlin_property_hides(node, name, ctx)) {
                ctx.bind_in_block(ctx.current_caller(), &pname, &pty);
            }
        }
        // Swift local variables (`let x: Type`, `let x = Type(...)`)
        (Language::Swift, "property_declaration") => {
            // Locals, and file-level globals (`let builder = DependencyGraphBuilder()` in a test
            // file, used by its test methods). Stored properties are fields.
            if !ctx.active_fn_stack.is_empty() || ctx.scope_stack.is_empty() {
                if let Some((pname, pty)) = extract_swift_prop_name_and_type(node, ctx) {
                    ctx.bind_swift_local(&pname, pty, node.child_by_field_id(ctx.ids.f_value));
                }
            }
        }
        // `{ (user: User, at) in .. }`
        (Language::Swift, "lambda_parameter") => {
            let mut cursor = node.walk();
            let mut parts = node.named_children(&mut cursor);
            let name = parts.by_ref().filter(|part| ctx.kind_of(*part) == "simple_identifier").last();
            let mut cursor = node.walk();
            let ty = node.named_children(&mut cursor).find(|part| ctx.kind_of(*part) != "simple_identifier");
            if let Some(name) = name {
                ctx.bind_local(ctx.text(name).trim(), ty.map_or(String::new(), |ty| swift_type_name(ctx.text(ty))));
            }
        }
        // `if let x = try? self.make(), let y: T = z`
        (Language::Swift, "if_statement" | "guard_statement" | "while_statement") => {
            if ctx.active_fn_stack.is_empty() && !ctx.scope_stack.is_empty() {
                return;
            }
            let mut cursor = node.walk();
            let parts: Vec<Node> = node.named_children(&mut cursor).collect();
            for (i, part) in parts.iter().enumerate() {
                if ctx.kind_of(*part) != "value_binding_pattern" {
                    continue;
                }
                let (Some(name), Some(value)) = (parts.get(i + 1), parts.get(i + 2)) else { break };
                if ctx.kind_of(*name) != "simple_identifier" {
                    continue;
                }
                let ty = match ctx.kind_of(*value) {
                    "type_annotation" => swift_type_name(ctx.text(*value).trim().trim_start_matches(':')),
                    // Not the condition after `if let x, y.isReady()`.
                    _ if !ctx.source[name.end_byte()..value.start_byte()].contains('=') => continue,
                    _ => swift_value_type(*value, ctx).unwrap_or_default(),
                };
                ctx.bind_swift_local(ctx.text(*name).trim(), ty, Some(*value));
            }
        }
        // `typealias Reply = HTTPClient.Response`
        (Language::Swift, "typealias_declaration") => {
            let mut cursor = node.walk();
            let Some(ty) = node.named_children(&mut cursor).filter(|n| ctx.kind_of(*n) == "user_type").last() else { return };
            let (Some(name), ty) = (node.child_by_field_id(ctx.ids.f_name), swift_type_name(ctx.text(ty))) else { return };
            let name = ctx.text(name).trim();
            if is_ident(name) && !ty.is_empty() && ty != name {
                let mut owner = ctx.scope_stack.join("::");
                owner.push_str(if owner.is_empty() { "" } else { "::" });
                ctx.field_types.push((owner + name, "=".to_string(), ty));
            }
        }
        // `case .exact(let rhs)`, `for rhs in list` next to a parameter `rhs`: another value.
        (Language::Swift, "pattern") => {
            let var = ctx.text(node).trim_start_lit("let ").trim_start_lit("var ").trim();
            if !ctx.parent_of(node).is_some_and(|p| ctx.kind_of(p) == "property_declaration") {
                ctx.bind_local(var, String::new());
            }
        }
        (Language::Cpp, "template_declaration") => {
            let (start, end) = (node.start_byte(), node.end_byte());
            ctx.cpp_template_params.retain(|(_, end)| *end > start);
            let Some(params) = node.child_by_field_id(ctx.ids.f_parameters) else { return };
            let mut cursor = params.walk();
            for param in params.named_children(&mut cursor) {
                // `typename T`, `class... Args`, `typename T = int`
                let text = ctx.text(param).split('=').next().unwrap_or("").trim_end();
                let name = text.rsplit(|c: char| !(c.is_alphanumeric() || c == '_')).next().unwrap_or("");
                if text.starts_with("typename") || text.starts_with("class") || text.starts_with("template") {
                    ctx.cpp_template_params.push((name, end));
                }
            }
        }
        // `using CTransactionRef = std::shared_ptr<const CTransaction>;`, `typedef Foo Bar;`:
        // what the name stands for is the entry `=` of its type.
        (Language::Cpp, "alias_declaration" | "type_definition") => {
            let Some(ty) = node.child_by_field_id(ctx.ids.f_type) else { return };
            // `using Conn = lib::Conn;`: another file may give the name to another class.
            let is_elsewhere = ctx.text(ty).contains("::");
            let ty = ctx.cpp_type(ctx.text(ty), node);
            // `typedef struct { int a; } Pair;` has no other name.
            if ty.is_empty() || ty.contains('{') {
                return;
            }
            let names = if kind == "alias_declaration" { ctx.ids.f_name } else { ctx.ids.f_declarator };
            let mut cursor = node.walk();
            let Some(names) = std::num::NonZeroU16::new(names) else { return };
            for name in node.children_by_field_id(names, &mut cursor) {
                // `typedef Row Line, *LineRef;`
                let name = ctx.text(name).trim_start_matches(['*', ' ']).trim_end();
                if is_ident(name) && (is_elsewhere || ty != name) {
                    ctx.field_types.push((name.to_string(), "=".to_string(), ty.clone()));
                }
            }
        }
        // `void Add(int key, bool sync = false);`: only the prototype says what a call may leave out.
        (Language::Cpp, "optional_parameter_declaration") => {
            let is_first = node.prev_named_sibling().is_none_or(|n| ctx.kind_of(n) != "optional_parameter_declaration");
            let Some(list) = ctx.parent_of(node).filter(|n| is_first && ctx.kind_of(*n) == "parameter_list") else { return };
            let Some(head) = ctx.parent_of(list).filter(|_| is_c_prototype_param(node, ctx)) else { return };
            let Some(name) = extract_c_declarator_name(head, ctx).filter(|name| is_ident(name)) else { return };
            let mut cursor = list.walk();
            let params: Vec<&str> = list.named_children(&mut cursor).map(|n| ctx.kind_of(n)).filter(|kind| *kind != "comment").collect();
            let needed = params.iter().take_while(|kind| **kind == "parameter_declaration").count();
            if params.iter().any(|kind| kind.starts_with("variadic")) {
                return;
            }
            let class = ctx.scope_stack.last().filter(|_| ctx.scope_is_namespace.last() == Some(&false));
            let owner = class.map_or(name.clone(), |class| format!("{class}::{name}"));
            ctx.field_types.push((owner, CPP_DEFAULTS.to_string(), format!("{needed}-{}", params.len())));
        }
        // `namespace fs = std::filesystem;`
        (Language::Cpp, "namespace_alias_definition") => {
            let text = ctx.text(node).trim_start_lit("namespace").trim_end_matches([';', ' ']);
            let Some((name, stands_for)) = text.split_once('=') else { return };
            let (name, stands_for) = (name.trim(), stands_for.trim().trim_start_lit("::"));
            if is_ident(name) && name != stands_for {
                ctx.field_types.push((name.to_string(), "=".to_string(), stands_for.to_string()));
            }
        }
        // `CChain& ActiveChain() const { .. }`: what a call of it gives, as for the prototype of a
        // member. A function outside every class is the entry `name()` of its file.
        (Language::Cpp, "function_definition") => {
            let (Some(ty), Some(name)) = (node.child_by_field_id(ctx.ids.f_type), node.child_by_field_id(ctx.ids.f_declarator)) else {
                return;
            };
            let ty = ctx.cpp_return_type(ty, name);
            let Some(name) = extract_c_declarator_name(name, ctx).filter(|name| is_ident(name)) else { return };
            let ty = if matches!(ty.as_str(), "void" | "bool" | "int") { "" } else { ty.as_str() };
            match ctx.scope_stack.last().filter(|_| ctx.scope_is_namespace.last() == Some(&false)) {
                Some(class) if !ty.is_empty() => ctx.field_types.push((class.clone(), name, ty.to_string())),
                Some(_) => {}
                None => ctx.bind_cpp_global(format!("{name}()"), ty),
            }
        }
        // C / C++ local variables & parameters: `Type v, w;`, `Type v(...)`, `auto v = Type(...)`,
        // `auto v = new Type(...)`, `const Type& param`
        (Language::C | Language::Cpp, "declaration" | "parameter_declaration" | "for_range_loop") => {
            if kind == "parameter_declaration" && is_c_prototype_param(node, ctx) {
                return;
            }
            let Some(ty) = node.child_by_field_id(ctx.ids.f_type) else { return };
            let Some(names) = std::num::NonZeroU16::new(ctx.ids.f_declarator) else { return };
            let mut cursor = node.walk();
            for name in node.children_by_field_id(names, &mut cursor) {
                bind_c_declarator(node, ty, name, ctx);
            }
            if ctx.language == Language::Cpp && node.prev_named_sibling().is_none() {
                if let Some(classes) = cpp_test_classes(node, ctx) {
                    ctx.bind_on_lines(CPP_TEST_CLASSES, &classes, node);
                }
            }
        }
        _ => {}
    }
}

/// `args` in `void Setup(Args& args);`: a name that nothing uses.
fn is_c_prototype_param<'t>(param: Node<'t>, ctx: &ExtractCtx<'_, 't>) -> bool {
    let mut node = param;
    while let Some(outer) = ctx.parent_of(node) {
        match ctx.kind_of(outer) {
            "parameter_list" | "function_declarator" | "pointer_declarator" | "reference_declarator"
            | "parenthesized_declarator" | "init_declarator" => node = outer,
            kind => return matches!(kind, "declaration" | "field_declaration" | "parameter_declaration" | "type_definition"),
        }
    }
    false
}

pub(crate) fn is_c_macro_name(name: &str) -> bool {
    name.len() > 3 && name.bytes().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_')
}

/// `DBTest` of `TEST_F(DBTest, Empty) {..}`: a function without a type that is written with the name
/// of a macro may be a member of the class that its first argument names. In
/// `BOOST_FIXTURE_TEST_CASE(empty, Setup)` it is another one.
fn cpp_test_classes<'t>(param: Node<'t>, ctx: &ExtractCtx<'_, 't>) -> Option<String> {
    let list = ctx.parent_of(param).filter(|n| ctx.kind_of(*n) == "parameter_list")?;
    let head = ctx.parent_of(list).filter(|n| ctx.kind_of(*n) == "function_declarator")?;
    let function = ctx.parent_of(head).filter(|n| ctx.kind_of(*n) == "function_definition")?;
    let name = ctx.text(head.child_by_field_id(ctx.ids.f_declarator)?);
    if !is_c_macro_name(name) || function.child_by_field_id(ctx.ids.f_type).is_some() {
        return None;
    }
    let mut cursor = list.walk();
    let given = if name.contains("FIXTURE") { usize::MAX } else { 1 };
    let names: Vec<&str> = list.named_children(&mut cursor).take(given).map(|arg| ctx.text(arg).trim()).collect();
    names.iter().all(|name| is_ident(name)).then(|| names.join(","))
}

/// One of the names of a C or C++ declaration, with its type.
fn bind_c_declarator<'a, 't>(node: Node<'t>, ty_node: Node<'t>, decl_node: Node<'t>, ctx: &mut ExtractCtx<'a, 't>) {
    let raw_ty = ctx.text(ty_node).trim();
    let mut ty = ctx.cpp_type(raw_ty, node);
    let (var_node, init_val) = if ctx.kind_of(decl_node) == "init_declarator" {
        (decl_node.child_by_field_id(ctx.ids.f_declarator), decl_node.child_by_field_id(ctx.ids.f_value))
    } else {
        (Some(decl_node), None)
    };
    let is_auto = ctx.language == Language::Cpp && raw_ty.split_whitespace().last() == Some("auto");
    // `const auto& [key, value] : map`, where the `&` is around the names.
    let mut pair = var_node.filter(|_| is_auto);
    while let Some(names) = pair {
        if ctx.kind_of(names) == "structured_binding_declarator" {
            let from = cpp_auto_value(node, init_val, ctx);
            let mut cursor = names.walk();
            for (at, name) in names.named_children(&mut cursor).enumerate() {
                let ty = match at {
                    0 | 1 if from.starts_with('@') && from != "@local" => format!("@{}:{from}", ["first", "second"][at]),
                    _ => "@local".into(),
                };
                ctx.bind_on_lines(ctx.text(name).trim(), &ty, node);
            }
            return;
        }
        pair = names.named_child(0).filter(|_| ctx.kind_of(names) == "reference_declarator");
    }
    let Some(var_name) = var_node.and_then(|vn| extract_c_declarator_name(vn, ctx)).filter(|name| is_ident(name)) else {
        return;
    };
    if is_auto && var_node.is_some_and(|n| ctx.kind_of(n) == "function_declarator") {
        // `auto output_file(..) -> ostream;`
        ty = ctx.cpp_return_type(ty_node, decl_node);
    } else if is_auto {
        ty = cpp_auto_value(node, init_val, ctx);
    } else if ctx.language == Language::Cpp && matches!(ty.as_str(), "iterator" | "const_iterator" | "reverse_iterator") {
        // `Coins::iterator it`, where the file may not say what `Coins` is.
        let list = raw_ty.rsplit_once_cc().map(|(list, _)| ctx.cpp_type(list, node)).filter(|list| is_ident(list));
        ty = list.map_or(ty.clone(), |list| format!("@in:{list}:{ty}"));
    }
    if ctx.language == Language::Cpp {
        // A type that a template leaves open.
        if ty.is_empty() && raw_ty.starts_with(|c: char| c.is_ascii_uppercase()) {
            ty.push_str("@local");
        }
        ctx.bind_on_lines(&var_name, &ty, node);
        let is_class = !ty.is_empty() && !ty.starts_with('@') && !ty.starts_with("std::");
        match var_node.filter(|_| is_class).and_then(|name| cpp_object_declarator(name, ctx)) {
            Some(is_object) => ctx.cpp_objects.insert(var_name, is_object),
            None => ctx.cpp_objects.remove(&var_name),
        };
    } else if !ty.is_empty() {
        ctx.bind_local(&var_name, ty);
    }
}

/// The type of the `auto` variable that `node` declares, with its first value or the list it goes
/// through.
fn cpp_auto_value<'a, 't>(node: Node<'t>, first: Option<Node<'t>>, ctx: &ExtractCtx<'a, 't>) -> String {
    let element = ctx.kind_of(node) == "for_range_loop";
    let value = if element { node.child_by_field_id(ctx.ids.f_right) } else { first };
    value.map_or_else(|| "@local".to_string(), |value| cpp_auto_type(value, element, ctx))
}

/// The type of an `auto` variable that starts as `value`, or as an element of it. Where the file
/// does not say, what it depends on: `@made:12:GetTip` is what the call of `GetTip` on line 12
/// gives, `@of:12:block.header` the type of a value there, and `@each:` in front an element of either.
/// `@first:` and `@second:` are the names of `auto [key, value]`.
/// `@local` is a variable of a type that is not known.
fn cpp_auto_type<'a, 't>(mut value: Node<'t>, element: bool, ctx: &ExtractCtx<'a, 't>) -> String {
    // `auto tip{GetTip()};`, `auto tip = (GetTip());`
    while let Some(inner) = value.named_child(0).filter(|_| {
        let kind = ctx.kind_of(value);
        value.named_child_count() == 1
            && (kind == "parenthesized_expression" || !element && matches!(kind, "initializer_list" | "argument_list"))
    }) {
        value = inner;
    }
    let from = match ctx.kind_of(value) {
        "new_expression" => value.child_by_field_id(ctx.ids.f_type).map(|ty| clean_cpp_type_name(ctx.text(ty))),
        "compound_literal_expression" => value.child_by_field_id(ctx.ids.f_type).map(|ty| ctx.cpp_type(ctx.text(ty), value)),
        "call_expression" => value.child_by_field_id(ctx.ids.f_function).and_then(|function| {
            let text = ctx.text(function).trim();
            let template = text.split('<').next().unwrap_or(text).trim();
            match template.rsplit_cc().next().unwrap_or(template) {
                make @ ("make_unique" | "make_shared") if text.ends_with('>') => {
                    let pointer = if make == "make_unique" { "unique_ptr" } else { "shared_ptr" };
                    Some(cpp_value_type(&format!("{pointer}{}", &text[template.len()..])))
                }
                cast if cast.ends_with("_cast") => cpp_template_arg(text, 0).map(|ty| ctx.cpp_type(ty, value)),
                // `std::unique_ptr<Foo>(new Foo())`
                "unique_ptr" | "shared_ptr" | "vector" | "map" | "set" | "string" | "optional" | "span"
                    if template.starts_with("std::") => Some(ctx.cpp_type(text, value)),
                _ => {
                    let (_, name) = extract_cpp_call_target(function, ctx)?;
                    is_ident(&name).then(|| format!("@made:{}:{name}", callee_name_row(function, ctx)))
                }
            }
        }),
        "identifier" | "field_expression" | "pointer_expression" | "subscript_expression" => {
            let from = cpp_receiver(value, ctx, 0);
            let names = from.trim_end_matches("[]");
            names.split('.').all(is_ident).then(|| format!("@of:{}:{from}", value.start_position().row + 1))
        }
        _ => None,
    };
    match from.filter(|from| !from.is_empty()) {
        Some(from) if element && from.starts_with('@') => format!("@each:{from}"),
        Some(from) if !element => from,
        _ => "@local".to_string(),
    }
}

/// Strip a trailing Rust generic turbofish (`foo::bar::<Vec<T>>` -> `foo::bar`)
/// while preserving any earlier `::` module/type separators.
fn strip_rust_turbofish(raw: &str) -> &str {
    let trimmed = raw.trim();
    if !trimmed.ends_with('>') {
        return trimmed;
    }
    let bytes = trimmed.as_bytes();
    let mut depth = 0i32;
    let mut open_idx = None;
    for i in (0..bytes.len()).rev() {
        match bytes[i] {
            b'>' => depth += 1,
            b'<' => {
                depth -= 1;
                if depth == 0 {
                    open_idx = Some(i);
                    break;
                }
            }
            _ => {}
        }
    }
    if let Some(idx) = open_idx {
        let before = trimmed[..idx].trim_end();
        if let Some(stripped) = before.strip_suffix("::") {
            return stripped.trim_end();
        }
        return before;
    }
    trimmed
}

fn callee_name_row<'a, 't>(mut node: Node<'t>, ctx: &ExtractCtx<'a, 't>) -> usize {
    for _ in 0..8 {
        let next = match ctx.kind_of(node) {
            "field_expression" | "selector_expression" => node.child_by_field_id(ctx.ids.f_field),
            "member_expression" => node.child_by_field_id(ctx.ids.f_property),
            "attribute" => node.child_by_field_id(ctx.ids.f_attribute),
            "member_access_expression"
            | "scoped_identifier"
            | "qualified_identifier"
            | "template_function"
            | "template_method" => node.child_by_field_id(ctx.ids.f_name),
            "generic_function" => node.child_by_field_id(ctx.ids.f_function),
            "parenthesized_expression" => node.named_child(0),
            _ => None,
        };
        if let Some(child) = next {
            node = child;
        } else {
            break;
        }
    }
    node.start_position().row + 1
}

/// The named nodes of a list without the comments between them.
fn count_listed(list: Node, ctx: &ExtractCtx) -> usize {
    let count = list.named_child_count();
    if count == 0 || memchr::memchr(b'/', ctx.text(list).as_bytes()).is_none() {
        return count;
    }
    let mut cur = list.walk();
    list.named_children(&mut cur).filter(|ch| !matches!(ctx.kind_of(ch), "comment" | "line_comment" | "block_comment")).count()
}

fn count_call_args<'a, 't>(call_node: Node<'t>, ctx: &ExtractCtx<'a, 't>) -> Option<u8> {
    // Kotlin: value arguments plus a trailing lambda (`get { }`, `foo(a) { }`).
    if ctx.language == Language::Kotlin {
        if !matches!(ctx.kind_of(call_node), "call_expression" | "constructor_invocation") {
            return None;
        }
        let mut n = 0usize;
        let mut cur = call_node.walk();
        for ch in call_node.named_children(&mut cur) {
            match ctx.kind_of(ch) {
                "value_arguments" => n += count_listed(ch, ctx),
                "annotated_lambda" => n += 1,
                _ => {}
            }
        }
        // `get("/a") { }` parses as a call wrapping `get("/a")`: the call is recorded from the
        // inner node, so the outer node's trailing lambda is one more argument.
        if let Some(outer) = ctx.parent_of(call_node) {
            if ctx.kind_of(outer) == "call_expression" && outer.named_child(0) == Some(call_node) {
                let mut cur = outer.walk();
                n += outer.named_children(&mut cur).filter(|c| ctx.kind_of(*c) == "annotated_lambda").count();
            }
        }
        return Some(n.min(254) as u8);
    }
    if !matches!(
        ctx.language,
        Language::Java | Language::CSharp | Language::Cpp | Language::C | Language::Go
    ) {
        return None;
    }
    let args = call_node.child_by_field_id(ctx.ids.f_arguments).or_else(|| {
        let mut cur = call_node.walk();
        let found = call_node
            .named_children(&mut cur)
            .find(|ch| matches!(ctx.kind_of(*ch), "argument_list" | "arguments"));
        found
    })?;
    if ctx.language == Language::Go {
        // `join(split(path))` hands on all that `split` gives.
        let only = args.named_child(0).filter(|_| args.named_child_count() == 1).map(|arg| without_brackets(arg, ctx));
        if only.is_some_and(|arg| ctx.kind_of(arg) == "call_expression") || may_be_on_go_type(call_node, ctx) {
            return None;
        }
    }
    Some(count_listed(args, ctx).min(254) as u8)
}

fn extract_cpp_call_target<'a, 't>(
    fn_node: Node<'t>,
    ctx: &ExtractCtx<'a, 't>,
) -> Option<(Option<String>, String)> {
    extract_cpp_call_target_inner(fn_node, ctx, 0)
}

fn extract_cpp_call_target_inner<'a, 't>(
    fn_node: Node<'t>,
    ctx: &ExtractCtx<'a, 't>,
    depth: usize,
) -> Option<(Option<String>, String)> {
    if depth > 8 {
        return None;
    }
    match ctx.kind_of(fn_node) {
        "parenthesized_expression" => fn_node
            .named_child(0)
            .and_then(|inner| extract_cpp_call_target_inner(inner, ctx, depth + 1)),
        "identifier" | "field_identifier" | "type_identifier" | "destructor_name"
        | "operator_name" | "operator_cast" => {
            let name = collapse_whitespace(ctx.text(fn_node).trim());
            if name.is_empty() {
                None
            } else {
                Some((None, name))
            }
        }
        "template_function" | "template_method" => fn_node
            .child_by_field_id(ctx.ids.f_name)
            .and_then(|n| extract_cpp_call_target_inner(n, ctx, depth + 1)),
        "qualified_identifier" => {
            let name_node = fn_node.child_by_field_id(ctx.ids.f_name)?;
            let (sub_recv, callee) = extract_cpp_call_target_inner(name_node, ctx, depth + 1)?;
            let scope = fn_node.child_by_field_id(ctx.ids.f_scope).and_then(|sn| {
                let cleaned = strip_cpp_template_args(ctx.text(sn));
                let trimmed = cleaned.trim().trim_matches(':').trim();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_string())
                }
            });
            // `fmt::format()` keeps its `::`: a value may be called `fmt` too.
            let combined_recv = match (scope, sub_recv) {
                (Some(s), Some(r)) => Some(format!("{}::{}", s, r)),
                (Some(s), None) => Some(format!("{s}::")),
                (None, r) => r,
            };
            Some((combined_recv, callee))
        }
        "field_expression" => {
            let field_node = fn_node.child_by_field_id(ctx.ids.f_field)?;
            let (_, callee) = extract_cpp_call_target_inner(field_node, ctx, depth + 1)?;
            let recv = fn_node.child_by_field_id(ctx.ids.f_argument).map(|arg| cpp_receiver(arg, ctx, depth + 1));
            Some((recv.filter(|r| !r.is_empty()), callee))
        }
        _ => None,
    }
}

/// What a C/C++ member is called on: the last name of the expression, with `()` after a call
/// (`chain().Tip()`) and `[]` after an element (`vout[i].IsNull()`).
fn cpp_receiver<'a, 't>(node: Node<'t>, ctx: &ExtractCtx<'a, 't>, depth: usize) -> String {
    let inner = |id| node.child_by_field_id(id).filter(|_| depth <= 8);
    match ctx.kind_of(node) {
        "this" => return "this".to_string(),
        "parenthesized_expression" => {
            if let Some(n) = node.named_child(0).filter(|_| depth <= 8) {
                return cpp_receiver(n, ctx, depth + 1);
            }
        }
        "pointer_expression" => {
            if let Some(n) = inner(ctx.ids.f_argument) {
                return cpp_receiver(n, ctx, depth + 1);
            }
        }
        "subscript_expression" => {
            if let Some(n) = inner(ctx.ids.f_argument) {
                let of = cpp_receiver(n, ctx, depth + 1);
                return if of.is_empty() || of.ends_with(['(', ')']) { of } else { of + "[]" };
            }
        }
        // `block.header.GetHash()` keeps the names it goes through.
        "field_expression" => {
            if let (Some(of), Some(field)) = (inner(ctx.ids.f_argument), node.child_by_field_id(ctx.ids.f_field)) {
                let field = ctx.text(field).trim();
                if is_ident(field) && matches!(ctx.kind_of(of), "identifier" | "field_expression" | "pointer_expression") {
                    let of = cpp_receiver(of, ctx, depth + 1);
                    if !of.is_empty() && !of.ends_with([')', ']']) {
                        return format!("{of}.{field}");
                    }
                }
            }
        }
        "call_expression" => {
            // `static_cast<Foo&>(x).go()` is a `Foo`.
            let function = inner(ctx.ids.f_function).filter(|f| !ctx.text(*f).contains("_cast<"));
            if let Some((_, name)) = function.and_then(|f| extract_cpp_call_target_inner(f, ctx, depth + 1)) {
                return name + "()";
            }
        }
        _ => {}
    }
    clean_receiver(ctx.text(node).trim())
}

/// The type node, the name node and the arguments of a C++ object that is made without `new`:
/// `Box box(1);`, `Box box{x, 2};`, `Box{x, 2}`.
fn cpp_made_object<'t>(node: Node<'t>, kind: &str, ctx: &ExtractCtx<'_, 't>) -> Option<(Node<'t>, Node<'t>, Node<'t>)> {
    if kind == "compound_literal_expression" {
        let ty = node.child_by_field_id(ctx.ids.f_type)?;
        return Some((ty, ty, node.child_by_field_id(ctx.ids.f_value)?));
    }
    let declaration = ctx.parent_of(node).filter(|outer| ctx.kind_of(*outer) == "declaration")?;
    let ty = declaration.child_by_field_id(ctx.ids.f_type)?;
    let name = node.child_by_field_id(ctx.ids.f_declarator).filter(|name| ctx.kind_of(*name) == "identifier")?;
    if kind == "init_declarator" {
        let args = node.child_by_field_id(ctx.ids.f_value)?;
        let is_list = matches!(ctx.kind_of(args), "argument_list" | "initializer_list");
        let is_value = args.prev_sibling().is_some_and(|before| ctx.kind_of(before) == "=");
        return (is_list && !is_value).then_some((ty, name, args));
    }
    // `Box box(x);` reads like a function that takes an `x`. In a function, where `x` is a variable,
    // it makes a `Box`.
    let block = ctx.parent_of(declaration)?;
    let args = node.child_by_field_id(ctx.ids.f_parameters)?;
    let makes = matches!(ctx.kind_of(block), "compound_statement" | "case_statement") && names_a_variable(args, ctx);
    makes.then_some((ty, name, args))
}

/// `(x)`, `(count(x), y)`: parameters without a name, one of them a variable.
fn names_a_variable<'t>(params: Node<'t>, ctx: &ExtractCtx<'_, 't>) -> bool {
    let mut cursor = params.walk();
    let mut params = params.named_children(&mut cursor);
    params.any(|param| {
        let Some(ty) = param.child_by_field_id(ctx.ids.f_type) else { return false };
        match param.child_by_field_id(ctx.ids.f_declarator) {
            None => ctx.kind_of(ty) == "type_identifier" && cpp_variable(ty, ctx).is_some(),
            Some(inner) => {
                ctx.kind_of(inner) == "abstract_function_declarator"
                    && inner.child_by_field_id(ctx.ids.f_parameters).is_some_and(|inner| names_a_variable(inner, ctx))
            }
        }
    })
}

/// The declaration of a name in the function before it, with its declarator there: also of an `int`,
/// which is no binding.
fn cpp_variable<'t>(name: Node<'t>, ctx: &ExtractCtx<'_, 't>) -> Option<(Node<'t>, Node<'t>)> {
    let text = ctx.text(name);
    let names_it = |decl: Node<'t>| {
        let field = std::num::NonZeroU16::new(ctx.ids.f_declarator)?;
        let mut cursor = decl.walk();
        let mut names = decl.children_by_field_id(field, &mut cursor);
        names.find_map(|of| {
            let of = if ctx.kind_of(of) == "init_declarator" { of.child_by_field_id(ctx.ids.f_declarator)? } else { of };
            (extract_c_declarator_name(of, ctx)? == text).then_some((decl, of))
        })
    };
    let mut inner = name;
    while let Some(outer) = ctx.parent_of(inner) {
        let head = match ctx.kind_of(outer) {
            "function_definition" | "lambda_expression" => outer.child_by_field_id(ctx.ids.f_declarator),
            "for_range_loop" => {
                if let Some(found) = names_it(outer) {
                    return Some(found);
                }
                None
            }
            _ => Some(outer),
        };
        if let Some(list) = head.map(|head| head.child_by_field_id(ctx.ids.f_parameters).unwrap_or(head)) {
            if let Some(found) = last_cpp_declaration(list, inner.start_byte(), &names_it, ctx) {
                return Some(found);
            }
        }
        if ctx.kind_of(outer) == "function_definition" {
            return None;
        }
        inner = outer;
    }
    None
}

/// The last declaration in `list` before the byte `end` that `names_it` takes: the nearest one. Also
/// one between `#if` and `#endif`.
fn last_cpp_declaration<'t, F>(list: Node<'t>, end: usize, names_it: &impl Fn(Node<'t>) -> Option<F>, ctx: &ExtractCtx<'_, 't>) -> Option<F> {
    let mut cursor = list.walk();
    let before = list.named_children(&mut cursor).take_while(|child| child.start_byte() < end);
    before.filter_map(|child| match ctx.kind_of(child) {
        "declaration" | "parameter_declaration" | "optional_parameter_declaration" => names_it(child),
        "preproc_if" | "preproc_ifdef" | "preproc_else" | "preproc_elif" => last_cpp_declaration(child, end, names_it, ctx),
        _ => None,
    }).last()
}

/// What an operand of a C++ operator is, when it can be an object: a variable that the function
/// declares with a class (`fee`, `*fee` of a pointer), or an object that is made here (`=CScript`).
fn cpp_operand<'t>(node: Node<'t>, ctx: &ExtractCtx<'_, 't>) -> Option<String> {
    let (name, through) = match ctx.kind_of(node) {
        "parenthesized_expression" => return cpp_operand(node.named_child(0)?, ctx),
        "compound_literal_expression" => {
            let ty = ctx.cpp_type(ctx.text(node.child_by_field_id(ctx.ids.f_type)?), node);
            return is_ident(&ty).then(|| format!("={ty}"));
        }
        "identifier" => (node, false),
        "pointer_expression" if ctx.text(node).starts_with('*') => {
            (node.child_by_field_id(ctx.ids.f_argument).filter(|of| ctx.kind_of(*of) == "identifier")?, true)
        }
        _ => return None,
    };
    let name = ctx.text(name);
    let is_object = *ctx.cpp_objects.get(name)? != through;
    (is_object && ctx.lookup_local_type(name).is_some_and(|ty| !ty.is_empty() && !ty.starts_with('@'))).then(|| name.to_string())
}

/// Whether a declarator is an object (`fee`, `&fee`) or a pointer to one (`*fee`), not a list, a
/// function or a pointer to a pointer.
fn cpp_object_declarator<'t>(mut declarator: Node<'t>, ctx: &ExtractCtx<'_, 't>) -> Option<bool> {
    if ctx.kind_of(declarator) == "reference_declarator" {
        declarator = declarator.named_child(0)?;
    }
    let pointed = declarator.child_by_field_id(ctx.ids.f_declarator).filter(|_| ctx.kind_of(declarator) == "pointer_declarator");
    (ctx.kind_of(pointed.unwrap_or(declarator)) == "identifier").then_some(pointed.is_none())
}

/// `fee + other`, `rows[i]`, `!fee` where an operand is an object: a call of `operator+` on
/// `@op:fee|other`.
fn extract_cpp_operator<'t>(node: Node<'t>, kind: &str, ctx: &mut ExtractCtx<'_, 't>) {
    let child = |id| node.child_by_field_id(id);
    let sign = child(ctx.ids.f_operator).map_or("[]", |sign| ctx.text(sign));
    if matches!(sign, "&&" | "||" | "&") && kind != "binary_expression" || matches!(sign, "&&" | "||") {
        return;
    }
    let (mut left, right, count) = match kind {
        "binary_expression" | "assignment_expression" => (child(ctx.ids.f_left), child(ctx.ids.f_right), 1),
        "subscript_expression" => (child(ctx.ids.f_argument), None, 1),
        // `a++` has a second parameter that nothing uses.
        "update_expression" => {
            let of = child(ctx.ids.f_argument);
            (of, None, u8::from(of.is_some_and(|of| of.start_byte() == node.start_byte())))
        }
        _ => (child(ctx.ids.f_argument), None, 0),
    };
    // `stream << a << b` gives the stream again.
    if matches!(sign, "<<" | ">>") {
        while let Some(of) = left.filter(|of| ctx.kind_of(*of) == "binary_expression") {
            left = of.child_by_field_id(ctx.ids.f_left);
        }
    }
    let left = left.and_then(|of| cpp_operand(of, ctx));
    let right = right.and_then(|of| cpp_operand(of, ctx));
    if left.is_none() && right.is_none() {
        return;
    }
    let row = child(ctx.ids.f_operator).unwrap_or(node).start_position().row;
    ctx.calls.push(ParsedCall {
        caller_qualified_name: ctx.current_caller(),
        receiver: Some(format!("@op:{}|{}", left.unwrap_or_default(), right.unwrap_or_default())),
        callee_name: format!("operator{sign}"),
        line: row + 1,
        arg_count: Some(count),
        labels: None,
    });
}

/// `X() : rng(seed)`: `@init.rng.=uint256`, with what is known of the value that `rng` gets.
pub(crate) const CPP_INIT: &str = "@init.";
/// Several values, none, or one that is no object: a number, a pointer.
pub(crate) const CPP_INIT_PLAIN: &str = "*";

/// What a field or base of a constructor's list is given: an object of a type (`=Foo`), what the same
/// field of another object holds (`=`), `CPP_INIT_PLAIN`, or nothing when it is not known.
fn cpp_init_value<'t>(name: &str, args: Node<'t>, ctx: &ExtractCtx<'_, 't>) -> String {
    let mut cursor = args.walk();
    let mut given = args.named_children(&mut cursor).filter(|arg| ctx.kind_of(*arg) != "comment");
    match (given.next(), given.next()) {
        (Some(value), None) => cpp_value_given(name, value, ctx).unwrap_or_default(),
        _ => CPP_INIT_PLAIN.to_string(),
    }
}

fn cpp_value_given<'t>(name: &str, value: Node<'t>, ctx: &ExtractCtx<'_, 't>) -> Option<String> {
    let plain = || Some(CPP_INIT_PLAIN.to_string());
    match ctx.kind_of(value) {
        "number_literal" | "string_literal" | "raw_string_literal" | "concatenated_string" | "char_literal" | "true" | "false"
        | "null" | "nullptr" | "new_expression" | "lambda_expression" | "sizeof_expression" => plain(),
        "pointer_expression" if ctx.text(value).starts_with('&') => plain(),
        "parenthesized_expression" => cpp_value_given(name, value.named_child(0)?, ctx),
        "compound_literal_expression" => {
            Some(format!("={}", ctx.cpp_type(ctx.text(value.child_by_field_id(ctx.ids.f_type)?), value)))
        }
        // `X(X&& other) : rng(std::move(other.rng))`
        "field_expression" => {
            let field = value.child_by_field_id(ctx.ids.f_field)?;
            (ctx.text(field) == name).then(|| "=".to_string())
        }
        "call_expression" => {
            let function = strip_cpp_template_args(ctx.text(value.child_by_field_id(ctx.ids.f_function)?));
            let args = value.child_by_field_id(ctx.ids.f_arguments)?;
            let passes_on = matches!(function.as_ref(), "std::move" | "move" | "std::forward");
            cpp_value_given(name, args.named_child(0).filter(|_| passes_on)?, ctx)
        }
        "identifier" => {
            let (declaration, declarator) = cpp_variable(value, ctx)?;
            let ty = ctx.text(declaration.child_by_field_id(ctx.ids.f_type)?);
            let is_number = is_c_primitive_type(ty.trim_start_lit("std::")) && ty != "auto";
            match cpp_object_declarator(declarator, ctx) {
                Some(true) if !is_number => {
                    let ty = ctx.cpp_type(ty, value);
                    (!ty.is_empty()).then(|| format!("={ty}"))
                }
                _ => plain(),
            }
        }
        _ => None,
    }
}

/// `count(x)` in `Box box(count(x));`, which is written like a parameter.
fn calls_in_cpp_params<'t>(params: Node<'t>, ctx: &mut ExtractCtx<'_, 't>) {
    let mut cursor = params.walk();
    for param in params.named_children(&mut cursor) {
        let given = param.child_by_field_id(ctx.ids.f_declarator).and_then(|inner| inner.child_by_field_id(ctx.ids.f_parameters));
        let (Some(called), Some(given)) = (param.child_by_field_id(ctx.ids.f_type), given) else { continue };
        let target = extract_cpp_call_target(called, ctx);
        if let Some((receiver, callee_name)) = target.filter(|(_, name)| is_ident(name) && !is_cpp_keyword(name)) {
            ctx.calls.push(ParsedCall {
                caller_qualified_name: ctx.current_caller(),
                receiver,
                callee_name,
                line: called.start_position().row + 1,
                arg_count: Some(given.named_child_count().min(254) as u8),
                labels: None,
            });
        }
        calls_in_cpp_params(given, ctx);
    }
}

fn extract_call<'a, 't>(
    node: Node<'t>,
    kind: &str,
    ctx: &mut ExtractCtx<'a, 't>,
    cursor: &mut tree_sitter::TreeCursor<'t>,
) {
    let fallback_line = node.start_position().row + 1;
    if ctx.language == Language::Cpp
        && matches!(
            kind,
            "binary_expression" | "assignment_expression" | "subscript_expression" | "unary_expression" | "update_expression"
        )
    {
        return extract_cpp_operator(node, kind, ctx);
    }
    let arg_count = count_call_args(node, ctx);

    let fn_node = match (ctx.language, kind) {
        // `Output(FILE* f) : Output(fileno(f)), Base(1), count(0)`: another constructor of the
        // class and one of its base, not the field.
        (Language::Cpp, "field_initializer") => {
            let Some(made) = node.named_child(0) else { return };
            let name = clean_cpp_type_name(ctx.text(made));
            let caller = ctx.current_caller();
            let own = caller.rsplit_once_cc().is_some_and(|(class, _)| class.rsplit_cc().next() == Some(name.as_str()));
            let mut cursor = node.walk();
            let args = node.named_children(&mut cursor).find(|n| matches!(ctx.kind_of(*n), "argument_list" | "initializer_list"));
            let receiver = match args.filter(|_| !own) {
                Some(args) => format!("{CPP_INIT}{name}.{}", cpp_init_value(&name, args, ctx)),
                None => "@new".to_string(),
            };
            if is_ident(&name) {
                ctx.calls.push(ParsedCall {
                    caller_qualified_name: caller,
                    receiver: Some(receiver),
                    callee_name: name,
                    line: made.start_position().row + 1,
                    arg_count: args.map(|args| count_listed(args, ctx).min(254) as u8),
                    labels: None,
                });
            }
            return;
        }
        (Language::Cpp, "new_expression") => {
            if let Some(ty_node) = node.child_by_field_id(ctx.ids.f_type) {
                let ty = clean_cpp_type_name(ctx.text(ty_node));
                if !ty.is_empty() {
                    ctx.calls.push(ParsedCall {
                        caller_qualified_name: ctx.current_caller(),
                        receiver: Some("@new".to_string()),
                        callee_name: ty,
                        line: ty_node.start_position().row + 1,
                        arg_count,
                        labels: None,
                    });
                }
            }
            return;
        }
        (Language::Cpp, "init_declarator" | "compound_literal_expression" | "function_declarator") => {
            let Some((ty, name, args)) = cpp_made_object(node, kind, ctx) else { return };
            let class = ctx.cpp_type(ctx.text(ty), node);
            if is_ident(&class) && !is_cpp_keyword(&class) {
                let mut cursor = args.walk();
                let given = args.named_children(&mut cursor).filter(|arg| ctx.kind_of(*arg) != "comment").count();
                ctx.calls.push(ParsedCall {
                    caller_qualified_name: ctx.current_caller(),
                    receiver: Some("@new".to_string()),
                    callee_name: class,
                    line: name.start_position().row + 1,
                    arg_count: Some(given.min(254) as u8),
                    labels: None,
                });
            }
            if kind == "function_declarator" {
                calls_in_cpp_params(args, ctx);
            }
            return;
        }
        (Language::C | Language::Cpp, "call_expression") => {
            if let Some(fn_node) = node.child_by_field_id(ctx.ids.f_function) {
                let call_line = callee_name_row(fn_node, ctx);
                if let Some((recv, callee)) = extract_cpp_call_target(fn_node, ctx) {
                    if !callee.is_empty()
                        && !is_cpp_keyword(&callee)
                        && !is_noise_call_with_recv(ctx.language, &callee, recv.as_deref())
                    {
                        // `less(a, b)` on an object.
                        if ctx.language == Language::Cpp && recv.is_none() && ctx.kind_of(fn_node) == "identifier" {
                            if let Some(object) = cpp_operand(fn_node, ctx) {
                                ctx.calls.push(ParsedCall {
                                    caller_qualified_name: ctx.current_caller(),
                                    receiver: Some(format!("@op:{object}|")),
                                    callee_name: "operator()".to_string(),
                                    line: call_line,
                                    arg_count,
                                    labels: None,
                                });
                            }
                        }
                        let labels = cpp_given_type(fn_node, &callee, ctx);
                        ctx.calls.push(ParsedCall {
                            caller_qualified_name: ctx.current_caller(),
                            receiver: recv.filter(|s| !s.is_empty()),
                            callee_name: callee,
                            line: call_line,
                            arg_count,
                            labels,
                        });
                    }
                    return;
                }
            }
            node.child_by_field_id(ctx.ids.f_function)
        }
        (
            Language::Rust
            | Language::TypeScript
            | Language::Tsx
            | Language::JavaScript
            | Language::Go,
            "call_expression",
        ) => node.child_by_field_id(ctx.ids.f_function),
        // `load[Config](path)` is mostly a call.
        (Language::Go, "type_conversion_expression") => node
            .child_by_field_id(ctx.ids.f_type)
            .filter(|ty| ctx.kind_of(*ty) == "generic_type")
            .and_then(|ty| ty.child_by_field_id(ctx.ids.f_type)),
        (Language::Python, "call") => node.child_by_field_id(ctx.ids.f_function),
        (Language::Ruby, "call") => {
            let name_node = node.child_by_field_id(ctx.ids.f_method);
            let name = name_node.map(|n| ctx.text(n).trim());
            let call_line = name_node
                .map(|n| n.start_position().row + 1)
                .unwrap_or(fallback_line);
            let obj = node
                .child_by_field_id(ctx.ids.f_receiver)
                .map(|n| literal_receiver(n, ctx).unwrap_or_else(|| clean_ruby_receiver(ctx.text(n))))
                .map(|r| if r.is_empty() { LOST_RECEIVER.to_string() } else { r });
            if let Some(callee) = name {
                if !callee.is_empty()
                    && !matches!(
                        callee,
                        "require"
                            | "require_relative"
                            | "include"
                            | "extend"
                            | "prepend"
                            | "attr_reader"
                            | "attr_writer"
                            | "attr_accessor"
                            | "def_delegator"
                            | "def_delegators"
                            | "private"
                            | "protected"
                            | "public"
                            | "module_function"
                    )
                {
                    if obj.is_none() && matches!(callee, "let" | "let!" | "let_it_be" | "subject" | "subject!") {
                        let first = node.child_by_field_id(ctx.ids.f_arguments).and_then(|a| a.named_child(0));
                        if let Some(name) = first {
                            ctx.ruby_lets.insert(ctx.text(name).trim().trim_start_matches(':'));
                        }
                    }
                    if ctx.file_is_test && obj.is_none() && is_rspec_dsl(callee) {
                        return;
                    }
                    if obj.as_deref().is_none_or(|on| on == "self") && in_ruby_own_new(ctx) && ruby_alias_of(callee, ctx) == Some("new") {
                        push_ruby_super_new(call_line, ctx);
                        return;
                    }
                    // Q4: `ClassName.new(...)` -> `@new` constructor call
                    if callee == "new" {
                        if let Some(ref recv) = obj {
                            let cls_ty = clean_ruby_const_name(recv);
                            if !cls_ty.is_empty()
                                && cls_ty
                                    .chars()
                                    .next()
                                    .map(|c| c.is_ascii_uppercase())
                                    .unwrap_or(false)
                            {
                                // `Gem::Version.new`: the namespace rides on the receiver
                                // (`@new:Gem`) so only a class under it matches.
                                let raw_recv = node
                                    .child_by_field_id(ctx.ids.f_receiver)
                                    .map(|r| ctx.text(r))
                                    .unwrap_or(recv.as_str());
                                let ns = raw_recv
                                    .trim()
                                    .trim_start_lit("::")
                                    .rsplit_once_cc()
                                    .map(|(ns, _)| ns.trim())
                                    .filter(|ns| {
                                        ns.split("::").all(|seg| {
                                            is_ident(seg)
                                                && seg.starts_with(|c: char| c.is_ascii_uppercase())
                                        })
                                    });
                                ctx.calls.push(ParsedCall {
                                    caller_qualified_name: ctx.current_caller(),
                                    receiver: Some(match ns {
                                        Some(ns) => format!("@new:{ns}"),
                                        None => "@new".to_string(),
                                    }),
                                    callee_name: cls_ty,
                                    line: call_line,
                                    arg_count: None,
                                    labels: None,
                                });
                                return;
                            }
                        }
                    }
                    // Ruby parses the LHS of obj.value = rhs as a call to value.
                    if obj.is_some() && node.parent().is_some_and(|parent| {
                        ctx.kind_of(parent) == "assignment"
                            && parent.child_by_field_id(ctx.ids.f_left) == Some(node)
                    }) {
                        ctx.calls.push(ParsedCall {
                            caller_qualified_name: ctx.current_caller(),
                            receiver: obj,
                            callee_name: format!("{callee}="),
                            line: call_line,
                            arg_count: Some(1),
                            labels: None,
                        });
                        return;
                    }
                    if !is_noise_call_with_recv(ctx.language, callee, obj.as_deref()) {
                        ctx.calls.push(ParsedCall {
                            caller_qualified_name: ctx.current_caller(),
                            receiver: obj,
                            callee_name: callee.to_string(),
                            line: call_line,
                            arg_count: None,
                            labels: None,
                        });
                    }
                }
            }
            return;
        }
        (Language::Ruby, "super") => {
            if in_ruby_own_new(ctx) {
                push_ruby_super_new(fallback_line, ctx);
            }
            return;
        }
        (Language::Ruby, "identifier") => {
            let ident = ctx.text(node).trim();
            let outside = ctx.active_fn_stack.is_empty();
            if outside
                && (ctx.ruby_locals.get(ident).is_some_and(|&end| node.start_byte() < end)
                    || is_ruby_word_outside(ident))
            {
                return;
            }
            if ident.is_empty()
                || is_ruby_keyword(ident)
                || (ctx.file_is_test && is_rspec_dsl(ident))
            {
                return;
            }
            if let Some(parent) = ctx.parent_of(node) {
                let pk = ctx.kind_of(parent);
                // `def f(a, captures = union_captures)`: a default value calls `union_captures`
                // unless it names an earlier parameter.
                if matches!(pk, "optional_parameter" | "keyword_parameter")
                    && parent
                        .child_by_field_id(ctx.ids.f_value)
                        .is_some_and(|v| v.id() == node.id())
                {
                    let earlier_param = ctx.parent_of(parent).is_some_and(|list| {
                        let mut cur = list.walk();
                        let found = list.named_children(&mut cur)
                            .take_while(|p| p.id() != parent.id())
                            .any(|p| {
                                p.child_by_field_id(ctx.ids.f_name)
                                    .or_else(|| (ctx.kind_of(p) == "identifier").then_some(p))
                                    .is_some_and(|n| ctx.text(n).trim() == ident)
                            });
                        found
                    });
                    if !earlier_param && ctx.lookup_local_type(ident).is_none() {
                        ctx.calls.push(ParsedCall {
                            caller_qualified_name: ctx.current_caller(),
                            receiver: None,
                            callee_name: ident.to_string(),
                            line: fallback_line,
                            arg_count: None,
                            labels: None,
                        });
                    }
                    return;
                }
                if matches!(
                    pk,
                    "method"
                        | "singleton_method"
                        | "method_parameters"
                        | "block_parameters"
                        | "lambda_parameters"
                        | "optional_parameter"
                        | "keyword_parameter"
                        | "splat_parameter"
                        | "hash_splat_parameter"
                        | "block_parameter"
                        | "destructured_parameter"
                        | "hash_key_symbol"
                        | "simple_symbol"
                        | "exception_variable"
                        | "alias"
                        | "undef"
                        | "class"
                        | "module"
                        | "scope_resolution"
                        | "left_assignment_list"
                ) {
                    return;
                }
                if pk == "call"
                    && parent
                        .child_by_field_id(ctx.ids.f_method)
                        .is_some_and(|m| m.id() == node.id())
                {
                    return;
                }
                // A receiver that is no local (`scope.full_name(x)` with `attr_reader :scope`)
                // calls a method of `self`: `@rbself` resolves it on the caller's class only.
                if pk == "call"
                    && parent
                        .child_by_field_id(ctx.ids.f_receiver)
                        .is_some_and(|r| r.id() == node.id())
                {
                    if outside {
                        push_ruby_loose(ident, fallback_line, ctx);
                    } else if ctx.lookup_local_type(ident).is_none() {
                        ctx.calls.push(ParsedCall {
                            caller_qualified_name: ctx.current_caller(),
                            receiver: Some("@rbself".to_string()),
                            callee_name: ident.to_string(),
                            line: fallback_line,
                            arg_count: None,
                            labels: None,
                        });
                    }
                    return;
                }
                if matches!(pk, "assignment" | "operator_assignment")
                    && parent
                        .child_by_field_id(ctx.ids.f_left)
                        .is_some_and(|l| l.id() == node.id())
                {
                    return;
                }
                if pk == "pair"
                    && parent
                        .child_by_field_id(ctx.ids.f_key)
                        .is_some_and(|k| k.id() == node.id())
                {
                    return;
                }
            }
            if outside {
                push_ruby_loose(ident, fallback_line, ctx);
            } else if ctx.lookup_local_type(ident).is_none() {
                ctx.calls.push(ParsedCall {
                    caller_qualified_name: ctx.current_caller(),
                    receiver: None,
                    callee_name: ident.to_string(),
                    line: fallback_line,
                    arg_count: None,
                    labels: None,
                });
            }
            return;
        }
        (Language::Php, "function_call_expression") => {
            let function = node.child_by_field_id(ctx.ids.f_function);
            if let Some(name) = function.filter(|f| matches!(ctx.kind_of(*f), "qualified_name" | "relative_name")) {
                let (namespace, callee) = php_function_name(ctx.text(name).trim(), ctx);
                if is_ident(&callee) && !is_noise_call_with_recv(ctx.language, &callee, None) {
                    ctx.calls.push(ParsedCall {
                        caller_qualified_name: ctx.current_caller(),
                        receiver: Some(format!("{PHP_NAMESPACE}{namespace}")),
                        callee_name: callee,
                        line: name.start_position().row + 1,
                        arg_count: None,
                        labels: None,
                    });
                }
                return;
            }
            function
        }
        (Language::Php, "object_creation_expression") => {
            if let Some(ty) = extract_php_new_type(node, ctx) {
                if ty == "@super_ctor" {
                    ctx.calls.push(ParsedCall {
                        caller_qualified_name: ctx.current_caller(),
                        receiver: Some("@super_ctor".to_string()),
                        callee_name: "__construct".to_string(),
                        line: fallback_line,
                        arg_count: None,
                        labels: None,
                    });
                } else {
                    ctx.calls.push(ParsedCall {
                        caller_qualified_name: ctx.current_caller(),
                        receiver: Some("@new".to_string()),
                        callee_name: ty,
                        line: fallback_line,
                        arg_count: None,
                        labels: None,
                    });
                }
            }
            return;
        }
        (
            Language::Php,
            "member_call_expression" | "nullsafe_member_call_expression" | "scoped_call_expression",
        ) => {
            let name_node = node.child_by_field_id(ctx.ids.f_name);
            let name = name_node.map(|n| ctx.text(n).trim());
            let call_line = name_node
                .map(|n| n.start_position().row + 1)
                .unwrap_or(fallback_line);
            let obj = node
                .child_by_field_id(ctx.ids.f_object)
                .or_else(|| node.child_by_field_id(ctx.ids.f_scope))
                .map(|n| {
                    if matches!(ctx.kind_of(n), "member_call_expression" | "nullsafe_member_call_expression")
                        && n.child_by_field_id(ctx.ids.f_object).is_some_and(|o| ctx.text(o) == "$this")
                    {
                        // `$this->compiler()->m()`: mark the receiver as a call result (`compiler()`)
                        // so the resolver types it from the method's return type, never from a
                        // same-named property. The resolver strips the marker before anything else.
                        if let Some(method) = n.child_by_field_id(ctx.ids.f_name) {
                            return format!("{}()", ctx.text(method).trim());
                        }
                    }
                    // `redirect()->route()`: the result of a plain function call, marked
                    // `@fncall:redirect` so the resolver types it from a function's return type,
                    // never from a property or a same-named method.
                    if ctx.kind_of(n) == "function_call_expression" {
                        if let Some(f) = n.child_by_field_id(ctx.ids.f_function) {
                            if matches!(ctx.kind_of(f), "name" | "qualified_name") {
                                let fname = clean_php_type_name(ctx.text(f));
                                if is_ident(&fname) {
                                    return format!("@fncall:{fname}");
                                }
                            }
                        }
                    }
                    // `(new Route(...))->bind()`: an instance call on a new object, marked
                    // `new Route` so it is not taken for a static `Route::bind()`. A chain on it
                    // (`(new C(...))->map(...)->sort()`) is marked the same way.
                    let unparen = |x: Node<'t>| {
                        if ctx.kind_of(x) == "parenthesized_expression" {
                            x.named_child(0).unwrap_or(x)
                        } else {
                            x
                        }
                    };
                    let mut inner = unparen(n);
                    while matches!(
                        ctx.kind_of(inner),
                        "member_call_expression" | "nullsafe_member_call_expression"
                    ) {
                        match inner.child_by_field_id(ctx.ids.f_object) {
                            Some(o) => inner = unparen(o),
                            None => break,
                        }
                    }
                    let clean = clean_php_receiver(ctx.text(n));
                    if ctx.kind_of(inner) == "object_creation_expression"
                        && kind != "scoped_call_expression"
                        && is_ident(&clean)
                    {
                        return format!("new {clean}");
                    }
                    // A variable, a property or a call of that name is not `parent::`.
                    if clean == "parent" && ctx.text(n).trim() != "parent" {
                        return "this.parent".to_string();
                    }
                    with_own_path(clean, ctx.text(n))
                })
                .filter(|s| !s.is_empty());
            if let Some(callee) = name {
                if !callee.is_empty()
                    && !is_noise_call_with_recv(ctx.language, callee, obj.as_deref())
                {
                    ctx.calls.push(ParsedCall {
                        caller_qualified_name: ctx.current_caller(),
                        receiver: obj,
                        callee_name: callee.to_string(),
                        line: call_line,
                        arg_count: None,
                        labels: None,
                    });
                }
            }
            return;
        }
        (Language::CSharp, "invocation_expression") => {
            if let Some(fn_n) = node.child_by_field_id(ctx.ids.f_function) {
                let member = csharp_member(fn_n, ctx);
                let (recv, callee, call_line) = if let Some((expr_n, name_n)) = member {
                    let (expr_n, name_n) = (Some(expr_n), Some(name_n));
                    // `CreateController().GetPluginImage()`: the receiver is the result of a bare
                    // call, marked `CreateController()` so the resolver types it from that
                    // method's return type.
                    let bare_call = expr_n
                        .filter(|n| ctx.kind_of(*n) == "invocation_expression")
                        .and_then(|n| n.child_by_field_id(ctx.ids.f_function))
                        .filter(|f| matches!(ctx.kind_of(*f), "identifier" | "generic_name"))
                        .map(|f| strip_cpp_template_args(ctx.text(f).trim()))
                        .filter(|f| is_ident(f));
                    // `Policy.Handle<E>().Or<F>().CircuitBreaker()`: a call chain, kept as
                    // `Policy.Handle().Or()` so the resolver follows each return type.
                    let chain = expr_n
                        .filter(|n| bare_call.is_none() && ctx.kind_of(*n) == "invocation_expression")
                        .and_then(|n| csharp_chain_receiver(n, ctx, 0))
                        .filter(|c| c.contains('.'));
                    let literal = expr_n.and_then(|n| literal_receiver(n, ctx));
                    let r = match (bare_call, chain) {
                        _ if literal.is_some() => literal,
                        (Some(f), _) => Some(format!("{f}()")),
                        (None, Some(c)) => Some(c),
                        // `PolicyResult<TResult>.Failure(..)`, `Ns.Service<A, B>.Merge(..)`: the
                        // generic type is the receiver, not its last type argument.
                        (None, None) => expr_n
                            .and_then(|n| {
                                let generic = match ctx.kind_of(n) {
                                    "generic_name" | "conditional_access_expression" => true,
                                    "member_access_expression" => n
                                        .child_by_field_id(ctx.ids.f_name)
                                        .is_some_and(|nm| ctx.kind_of(nm) == "generic_name"),
                                    _ => false,
                                };
                                if generic {
                                    csharp_chain_receiver(n, ctx, 0)
                                } else {
                                    None
                                }
                            })
                            .or_else(|| {
                                // `(await a.Load()).Run()`, `items[0].Run()`, `new Foo<int>().Run()`,
                                // `a.Load().Next.Run()`
                                let value = expr_n.filter(|n| {
                                    matches!(
                                        ctx.kind_of(*n),
                                        "element_access_expression" | "parenthesized_expression" | "object_creation_expression"
                                            | "postfix_unary_expression"
                                    ) || matches!(ctx.kind_of(*n), "member_access_expression" | "conditional_access_expression")
                                        && csharp_chain_receiver(*n, ctx, 0).is_none_or(|chain| chain.contains('('))
                                });
                                let value = value.map(|n| csharp_value(n, ctx)).filter(|value| value != "@local");
                                value.map(|value| format!("{CSHARP_VALUE}{value}"))
                            })
                            .or_else(|| expr_n.map(|n| clean_java_csharp_receiver(ctx.text(n))))
                            .map(|r| {
                                // `(x as string).Trim()` is no call on the type, as `string.Join(..)` is.
                                let is_cast = is_csharp_type_keyword(&r) && expr_n.is_some_and(|n| ctx.kind_of(n) != "predefined_type");
                                if r.is_empty() || is_cast { LOST_RECEIVER.to_string() } else { r }
                            }),
                    };
                    let raw_c = name_n.map(|n| ctx.text(n).trim()).unwrap_or("");
                    let c = strip_cpp_template_args(raw_c);
                    let cl = name_n
                        .map(|n| n.start_position().row + 1)
                        .unwrap_or(fallback_line);
                    (r, c, cl)
                } else {
                    let raw_c = ctx.text(fn_n).trim();
                    let c = strip_cpp_template_args(raw_c);
                    (None, c, fn_n.start_position().row + 1)
                };
                // `fixture.Freeze<Mock<ITaskManager>>()` returns a mock too. Only the method's
                // generic name is read: the whole callee text of a long chain is not.
                let generic_name = match ctx.kind_of(fn_n) {
                    "generic_name" => Some(fn_n),
                    _ => member.map(|(_, name)| name).filter(|n| ctx.kind_of(*n) == "generic_name"),
                };
                let class = member.map_or("", |(on, _)| ctx.text(on));
                let mut labels = csharp_type_args(generic_name.map_or("", |n| ctx.text(n)), class);
                let before = member.and_then(|(on, _)| on.child_by_field_id(ctx.ids.f_function));
                let before = before.map(|f| csharp_member(f, ctx).map_or(f, |(_, name)| name));
                if let Some(name) = before.filter(|name| ctx.kind_of(*name) == "generic_name").map(|name| ctx.text(name)) {
                    let one = name.split_once('<').and_then(|(_, arg)| arg.trim_end().strip_suffix('>'));
                    let one = one.filter(|_| type_arg_count(name) == 1).map_or(String::new(), |arg| ctx.csharp_type(arg));
                    if !one.is_empty() {
                        let counts = labels.unwrap_or_else(|| format!("{CSHARP_TYPE_ARGS}0,0").into());
                        labels = Some(format!("{counts}:{one}").into());
                    }
                }
                if let Some(g) = generic_name {
                    let gt = ctx.text(g);
                    if let Some(i) = gt.find("<Mock<") {
                        if let Some(t) = gt[i + 1..].trim_end().strip_suffix('>').map(str::to_owned) {
                            csharp_record_mock(node, &t, ctx);
                        }
                    }
                }
                // Moq: `mock.Setup(ds => ds.GetFilePaths(...))` calls the mocked type's member.
                if matches!(
                    callee.as_ref(),
                    "Setup" | "SetupGet" | "SetupSet" | "SetupSequence" | "Verify" | "VerifyGet" | "VerifySet"
                ) {
                    if let Some(ty) = recv.as_deref().and_then(|r| ctx.cs_mock_types.get(r)).cloned() {
                        if let Some((param, range)) = csharp_first_lambda_param(node, ctx) {
                            ctx.cs_mock_lambdas.push((range.0, range.1, param.to_string(), ty));
                        }
                    }
                }
                // A call on a Moq setup lambda's parameter is a call on the mocked type.
                let recv = match recv {
                    Some(r) if !ctx.cs_mock_lambdas.is_empty() => {
                        let at = node.start_byte();
                        let mocked = ctx.cs_mock_lambdas.iter().rev().find(|(a, b, p, _)| *a <= at && at < *b && *p == r);
                        Some(mocked.map_or(r, |m| m.3.clone()))
                    }
                    other => other,
                };
                if !callee.is_empty()
                    && is_ident(&callee)
                    && !is_noise_call_with_recv(ctx.language, &callee, recv.as_deref())
                {
                    ctx.calls.push(ParsedCall {
                        caller_qualified_name: ctx.current_caller(),
                        receiver: recv,
                        callee_name: callee.into_owned(),
                        line: call_line,
                        arg_count,
                        labels,
                    });
                }
            }
            return;
        }
        (Language::CSharp, "object_creation_expression") => {
            if let Some(ty_node) = node.child_by_field_id(ctx.ids.f_type) {
                csharp_record_mock(node, ctx.text(ty_node), ctx);
                let mut ty = clean_java_csharp_type_name(ctx.text(ty_node));
                let mut receiver = "@new".to_string();
                let mut labels = csharp_type_args("", ctx.text(ty_node));
                // An alias names its target type; its outer type (`PolicyExtensionsAsync`) picks
                // between nested types of one name.
                if let Some(target) = ctx.cs_type_aliases.get(ctx.text(ty_node).trim()) {
                    labels = csharp_type_args("", target);
                    let target = strip_cpp_template_args(target);
                    let mut segs = target.rsplit('.');
                    if let Some(last) = segs.next().filter(|l| is_ident(l)) {
                        ty = last.to_string();
                        if let Some(outer) = segs.next().filter(|o| is_ident(o)) {
                            receiver = format!("@new:{outer}");
                        }
                    }
                } else if ctx.kind_of(ty_node) == "qualified_name" {
                    // `new Outer.Inner { .. }`: the qualifier picks between nested types of one
                    // name (a namespace qualifier still fits a top-level type).
                    let raw = ctx.text(ty_node);
                    let mut plain = String::with_capacity(raw.len());
                    let mut depth = 0usize;
                    for c in raw.chars() {
                        match c {
                            '<' => depth += 1,
                            '>' => depth = depth.saturating_sub(1),
                            c if depth == 0 && !c.is_whitespace() => plain.push(c),
                            _ => {}
                        }
                    }
                    let plain = plain.rsplit("::").next().unwrap_or(&plain);
                    let mut segs = plain.rsplit('.');
                    if segs.next().is_some() {
                        if let Some(outer) = segs.next().filter(|o| is_ident(o)) {
                            receiver = format!("@new:{outer}");
                        }
                    }
                }
                if !ty.is_empty() {
                    ctx.calls.push(ParsedCall {
                        caller_qualified_name: ctx.current_caller(),
                        receiver: Some(receiver),
                        callee_name: ty,
                        line: ty_node.start_position().row + 1,
                        arg_count,
                        labels,
                    });
                }
            }
            return;
        }
        // `[JellyfinMigration(...)]` constructs a `JellyfinMigrationAttribute`; named arguments
        // (`Inherited = true`) set properties and are not constructor arguments.
        (Language::CSharp, "attribute") => {
            let Some(name_node) = node.child_by_field_id(ctx.ids.f_name) else {
                return;
            };
            let name = clean_java_csharp_type_name(ctx.text(name_node));
            if name.is_empty() || csharp_framework_attribute(name.strip_suffix("Attribute").unwrap_or(&name)) {
                return;
            }
            let callee_name = if name.ends_with("Attribute") { name } else { format!("{name}Attribute") };
            let mut positional = 0u8;
            let mut c = node.walk();
            for ch in node.named_children(&mut c) {
                if ctx.kind_of(ch) != "attribute_argument_list" {
                    continue;
                }
                let mut ac = ch.walk();
                for a in ch.named_children(&mut ac) {
                    if ctx.kind_of(a) != "attribute_argument" {
                        continue;
                    }
                    let t = ctx.text(a);
                    let head = t.split(['=', ':', '(', '"']).next().unwrap_or("");
                    let named = t.len() > head.len() && matches!(t.as_bytes()[head.len()], b'=' | b':')
                        && !t[head.len()..].starts_with("==") && !t[head.len()..].starts_with("::");
                    if !named {
                        positional = positional.saturating_add(1);
                    }
                }
            }
            ctx.calls.push(ParsedCall {
                caller_qualified_name: ctx.current_caller(),
                receiver: Some("@new".to_string()),
                callee_name,
                line: name_node.start_position().row + 1,
                arg_count: Some(positional),
                labels: csharp_type_args("", ctx.text(name_node)),
            });
            return;
        }
        (Language::CSharp, "implicit_object_creation_expression") => {
            // Target-typed `T x = new(...);` -> recover target type from enclosing declaration/property
            let mut target_ty = String::new();
            let mut labels = None;
            let mut cur = ctx.parent_of(node);
            for _ in 0..4 {
                let Some(p) = cur else { break };
                let pk = ctx.kind_of(p);
                if matches!(pk, "variable_declaration" | "property_declaration") {
                    if let Some(tn) = p.child_by_field_id(ctx.ids.f_type) {
                        csharp_record_mock(node, ctx.text(tn), ctx);
                        target_ty = clean_java_csharp_type_name(ctx.text(tn));
                        labels = csharp_type_args("", ctx.text(tn));
                    }
                    break;
                }
                cur = ctx.parent_of(p);
            }
            if !target_ty.is_empty() {
                ctx.calls.push(ParsedCall {
                    caller_qualified_name: ctx.current_caller(),
                    receiver: Some("@new".to_string()),
                    callee_name: target_ty,
                    line: fallback_line,
                    arg_count,
                    labels,
                });
            }
            return;
        }
        (Language::CSharp, "constructor_initializer") => {
            let txt = ctx.text(node).trim();
            let head = txt
                .trim_start_matches(':')
                .trim()
                .split('(')
                .next()
                .unwrap_or("")
                .trim();
            if head == "base" {
                ctx.calls.push(ParsedCall {
                    caller_qualified_name: ctx.current_caller(),
                    receiver: Some("@super_ctor".to_string()),
                    callee_name: "@ctor".to_string(),
                    line: fallback_line,
                    arg_count,
                    labels: None,
                });
            } else if head == "this" {
                if let Some(cls_name) = ctx.scope_stack.last() {
                    let class = ctx.parent_of(node).and_then(|made| ctx.parent_of(made)).and_then(|body| ctx.parent_of(body));
                    let mut cur = node.walk();
                    let params = class.and_then(|c| c.named_children(&mut cur).find(|n| ctx.kind_of(*n) == "type_parameter_list"));
                    ctx.calls.push(ParsedCall {
                        caller_qualified_name: ctx.current_caller(),
                        receiver: Some("@new".to_string()),
                        callee_name: cls_name.clone(),
                        line: fallback_line,
                        arg_count,
                        labels: csharp_type_args("", params.map_or("", |n| ctx.text(n))),
                    });
                }
            }
            return;
        }
        (Language::Java, "method_invocation") => {
            let name_node = node.child_by_field_id(ctx.ids.f_name);
            let name = name_node.map(|n| ctx.text(n));
            let call_line = name_node
                .map(|n| n.start_position().row + 1)
                .unwrap_or(fallback_line);
            let obj = node
                .child_by_field_id(ctx.ids.f_object)
                .map(|n| {
                    if let Some(literal) = literal_receiver(n, ctx) {
                        return literal;
                    }
                    // Preserve the receiver for immediate factory chains such as
                    // ContiguousSet.create(range, domain).size().
                    if ctx.kind_of(n) == "method_invocation"
                        && n.child_by_field_id(ctx.ids.f_name).is_some_and(|name| {
                            matches!(ctx.text(name), "create" | "of" | "valueOf")
                        })
                    {
                        if let Some(ty) = infer_java_rhs_type(n, ctx) {
                            return ty;
                        }
                    }
                    // `Ordering.natural().nullsLast()`: the whole chain, typed step by step.
                    if ctx.kind_of(n) == "method_invocation" {
                        if let Some(chain) = java_chain_receiver(n, ctx) {
                            return chain;
                        }
                    }
                    clean_java_csharp_receiver(ctx.text(n))
                })
                .filter(|s| !s.is_empty());
            // `BoundedInputStream.builder().setMaxCount(n)`: the receiver `builder` is a call
            // result, marked `builder()` so the resolver never types it from a same-named field of
            // another class (`StringBuilderWriter.builder`).
            // Only static calls on a type (`Type.factory()`): an instance call's result
            // (`collection.spliterator()`) keeps its library type from the field map.
            let obj_is_call = node.child_by_field_id(ctx.ids.f_object).is_some_and(|n| {
                ctx.kind_of(n) == "method_invocation"
                    && n.child_by_field_id(ctx.ids.f_object).is_some_and(|o| {
                        ctx.kind_of(o) == "identifier"
                            && ctx.text(o).chars().next().is_some_and(|c| c.is_ascii_uppercase())
                    })
                    && obj.as_deref().is_some_and(|o| {
                        is_ident(o)
                            && n.child_by_field_id(ctx.ids.f_name).is_some_and(|m| ctx.text(m) == o)
                    })
            });
            if let Some(callee) = name {
                if !is_noise_call_with_recv(ctx.language, callee, obj.as_deref()) {
                    let written = node.child_by_field_id(ctx.ids.f_object).map_or("", |n| ctx.text(n));
                    let obj = if obj_is_call { obj.map(|o| format!("{o}()")) } else { obj.map(|o| with_own_path(o, written)) };
                    // A bare call inside `new T() { .. }` may be one of `T`'s methods.
                    // Not one in the constructor arguments (`new T(size()) { .. }`).
                    let obj = obj.or_else(|| {
                        if node.child_by_field_id(ctx.ids.f_object).is_some() {
                            return Some(LOST_RECEIVER.to_string());
                        }
                        let (s, e) = (node.start_byte(), node.end_byte());
                        let (ty, _, _) = ctx
                            .java_anon_types
                            .iter()
                            .rev()
                            .find(|(_, bs, be)| *bs <= s && e <= *be)?;
                        (!ty.is_empty()).then(|| format!("@anon:{ty}"))
                    });
                    ctx.calls.push(ParsedCall {
                        caller_qualified_name: ctx.current_caller(),
                        receiver: obj,
                        callee_name: callee.to_string(),
                        line: call_line,
                        arg_count,
                        labels: java_arg_type_hints(node, ctx),
                    });
                }
            }
            return;
        }
        // `enum Level { LOW, HIGH(2) }`: each constant is made by the constructor. A Kotlin one without
        // arguments does not look like a call.
        (Language::Java, "enum_constant") | (Language::Kotlin, "enum_entry") => {
            let mut cursor = node.walk();
            let args = node.named_children(&mut cursor).find(|n| matches!(ctx.kind_of(*n), "argument_list" | "value_arguments"));
            // The grammar also takes `actual val size get() = getSize()` in a class for an entry.
            let in_enum = |entry| {
                let class = ctx.parent_of(entry).and_then(|body| ctx.parent_of(body));
                class.is_some_and(|class| ctx.text(class).split("class ").next().is_some_and(|before| before.contains("enum")))
            };
            let is_call = ctx.language == Language::Java || args.is_some() && in_enum(node);
            let Some(name) = ctx.scope_stack.last().filter(|_| is_call) else { return };
            ctx.calls.push(ParsedCall {
                caller_qualified_name: ctx.scope_stack.join("::"),
                receiver: Some("@new".to_string()),
                callee_name: name.clone(),
                line: fallback_line,
                arg_count: Some(args.map_or(0, |args| count_listed(args, ctx).min(254) as u8)),
                labels: None,
            });
            return;
        }
        (Language::Java, "object_creation_expression") => {
            if let Some(ty_node) = node.child_by_field_id(ctx.ids.f_type) {
                let ty = clean_java_csharp_type_name(ctx.text(ty_node));
                if !ty.is_empty() {
                    // `new Outer.Builder()`
                    let outer = java_outer_class(ctx.text(ty_node));
                    ctx.calls.push(ParsedCall {
                        caller_qualified_name: ctx.current_caller(),
                        receiver: Some(outer.map_or("@new".to_string(), |o| format!("@new:{o}"))),
                        callee_name: ty,
                        line: ty_node.start_position().row + 1,
                        arg_count,
                        labels: None,
                    });
                }
            }
            return;
        }
        (Language::Java, "explicit_constructor_invocation") => {
            if let Some(cn) = node.child_by_field_id(ctx.ids.f_constructor) {
                let kw = ctx.text(cn).trim();
                if kw == "super" {
                    ctx.calls.push(ParsedCall {
                        caller_qualified_name: ctx.current_caller(),
                        receiver: Some("@super_ctor".to_string()),
                        callee_name: "@ctor".to_string(),
                        line: cn.start_position().row + 1,
                        arg_count,
                        labels: None,
                    });
                } else if kw == "this" {
                    if let Some(cls_name) = ctx.scope_stack.last() {
                        ctx.calls.push(ParsedCall {
                            caller_qualified_name: ctx.current_caller(),
                            receiver: Some("@new".to_string()),
                            callee_name: cls_name.clone(),
                            line: cn.start_position().row + 1,
                            arg_count,
                            labels: None,
                        });
                    }
                }
            }
            return;
        }
        (Language::Kotlin, "call_expression") => {
            extract_kotlin_call(node, arg_count, ctx);
            return;
        }
        (Language::Kotlin, "callable_reference") => {
            let raw = ctx.text(node).trim();
            if let Some((lhs, rhs)) = raw.rsplit_once_cc() {
                let callee = rhs.trim();
                let recv = clean_kotlin_swift_type_name(lhs);
                if is_ident(callee) {
                    ctx.calls.push(ParsedCall {
                        caller_qualified_name: ctx.current_caller(),
                        receiver: (!recv.is_empty()).then_some(recv),
                        callee_name: callee.to_string(),
                        line: fallback_line,
                        arg_count: None,
                        labels: None,
                    });
                }
            }
            return;
        }
        // `class CIOApplicationCall(...) : BaseApplicationCall(application)` and
        // `object : ForwardingSink(sink) { ... }` call the supertype's constructor.
        (Language::Kotlin, "constructor_invocation") => {
            if !ctx.parent_of(node).is_some_and(|p| ctx.kind_of(p) == "delegation_specifier") {
                return;
            }
            let mut c = node.walk();
            let ty_node = node.named_children(&mut c).find(|ch| !matches!(ctx.kind_of(*ch), "value_arguments"));
            let Some(ty_node) = ty_node else { return };
            let ty = clean_kotlin_swift_type_name(ctx.text(ty_node));
            if !is_ident(&ty) {
                return;
            }
            let caller = match ctx.active_fn_stack.last() {
                Some(f) => f.clone(),
                None if !ctx.scope_stack.is_empty() => ctx.scope_stack.join("::"),
                None => "<module>".to_string(),
            };
            ctx.calls.push(ParsedCall {
                caller_qualified_name: caller,
                receiver: Some("@new".to_string()),
                callee_name: ty,
                line: ty_node.start_position().row + 1,
                arg_count,
                labels: None,
            });
            return;
        }
        // `b and 0xff`, `f leftRotate s`: a call of the infix function named by the operator.
        // Recorded for completeness only (`@infix`): without the operand's type the infix
        // function of that name is unknown (`Int.and` is the standard library's).
        (Language::Kotlin, "infix_expression") => {
            let mut c = node.walk();
            let op = node.named_children(&mut c).nth(1).filter(|o| ctx.kind_of(*o) == "identifier");
            if let Some(op) = op {
                let name = ctx.text(op).trim();
                if is_ident(name) {
                    ctx.calls.push(ParsedCall {
                        caller_qualified_name: ctx.current_caller(),
                        receiver: Some("@infix".to_string()),
                        callee_name: name.to_string(),
                        line: op.start_position().row + 1,
                        arg_count: Some(1),
                        labels: None,
                    });
                }
            }
            return;
        }
        (Language::Kotlin, "constructor_delegation_call") => {
            let raw = ctx.text(node).trim();
            if raw.starts_with("super") {
                ctx.calls.push(ParsedCall {
                    caller_qualified_name: ctx.current_caller(),
                    receiver: Some("@super_ctor".to_string()),
                    callee_name: "@ctor".to_string(),
                    line: fallback_line,
                    arg_count: None,
                    labels: None,
                });
            } else if raw.starts_with("this") {
                if let Some(cls) = ctx.scope_stack.last() {
                    ctx.calls.push(ParsedCall {
                        caller_qualified_name: ctx.current_caller(),
                        receiver: Some("@new".to_string()),
                        callee_name: cls.clone(),
                        line: fallback_line,
                        arg_count: None,
                        labels: None,
                    });
                }
            }
            return;
        }
        (Language::Swift, "call_expression") => {
            extract_swift_call(node, fallback_line, ctx);
            return;
        }
        (Language::Swift, "constructor_expression") => {
            if let Some(ct) = node.child_by_field_id(ctx.ids.f_constructed_type) {
                let ty = clean_swift_type_name(ctx.text(ct));
                if !ty.is_empty() {
                    let labels = swift_call_labels(node, ctx);
                    ctx.calls.push(ParsedCall {
                        caller_qualified_name: ctx.swift_caller(),
                        receiver: Some("@new".to_string()),
                        callee_name: ty,
                        line: ct.start_position().row + 1,
                        arg_count: None,
                        labels,
                    });
                }
            }
            return;
        }
        (Language::Swift, "attribute") => {
            extract_swift_attribute_call(node, fallback_line, ctx);
            return;
        }
        (Language::Java, "method_reference") => {
            let raw = ctx.text(node).trim();
            if let Some((lhs_raw, rhs_raw)) = raw.rsplit_once_cc() {
                let rhs = rhs_raw.trim();
                let lhs = lhs_raw.trim();
                if rhs == "new" {
                    let ty = clean_java_csharp_type_name(lhs);
                    if !ty.is_empty() {
                        ctx.calls.push(ParsedCall {
                            caller_qualified_name: ctx.current_caller(),
                            receiver: Some("@new".to_string()),
                            callee_name: ty,
                            line: fallback_line,
                            arg_count: None,
                            labels: None,
                        });
                    }
                } else if is_ident(rhs) {
                    let recv = clean_java_csharp_receiver(lhs);
                    ctx.calls.push(ParsedCall {
                        caller_qualified_name: ctx.current_caller(),
                        receiver: (!recv.is_empty()).then_some(recv),
                        callee_name: rhs.to_string(),
                        line: fallback_line,
                        arg_count: None,
                        labels: None,
                    });
                }
            }
            return;
        }
        _ => None,
    };

    let Some(fn_node) = fn_node else { return };
    let line = callee_name_row(fn_node, ctx);

    // Python Celery task invocations (`my_task.delay(...)`, `my_task.apply_async(...)`,
    // `my_task.s(...)`, `my_task.si(...)`, `tasks.my_task.delay(...)`): emit a dedicated
    // `@py_task` / `@py_task:<mod>` call so the resolver links directly to the task function
    // without interfering with normal `.delay()` methods on classes.
    if ctx.language == Language::Python && ctx.kind_of(fn_node) == "attribute" {
        if let (Some(obj_node), Some(attr_node)) = (
            fn_node.child_by_field_id(ctx.ids.f_object),
            fn_node.child_by_field_id(ctx.ids.f_attribute),
        ) {
            let attr = ctx.text(attr_node).trim();
            if matches!(attr, "delay" | "apply_async" | "s" | "si" | "subtask" | "run") {
                match ctx.kind_of(obj_node) {
                    "identifier" => {
                        let task_name = ctx.text(obj_node).trim();
                        if task_name.len() >= 2
                            && is_ident(task_name)
                            && !is_noise_call(ctx.language, task_name)
                        {
                            ctx.calls.push(ParsedCall {
                                caller_qualified_name: ctx.current_caller(),
                                receiver: Some("@py_task".to_string()),
                                callee_name: task_name.to_string(),
                                line: fallback_line,
                                arg_count: None,
                                labels: None,
                            });
                        }
                    }
                    "attribute" => {
                        if let (Some(mod_obj), Some(task_attr)) = (
                            obj_node.child_by_field_id(ctx.ids.f_object),
                            obj_node.child_by_field_id(ctx.ids.f_attribute),
                        ) {
                            let task_name = ctx.text(task_attr).trim();
                            let recv_mod = clean_receiver(ctx.text(mod_obj).trim());
                            if task_name.len() >= 2
                                && is_ident(task_name)
                                && !is_noise_call(ctx.language, task_name)
                                && !recv_mod.is_empty()
                            {
                                ctx.calls.push(ParsedCall {
                                    caller_qualified_name: ctx.current_caller(),
                                    receiver: Some(format!("@py_task:{}", recv_mod)),
                                    callee_name: task_name.to_string(),
                                    line: fallback_line,
                                    arg_count: None,
                                    labels: None,
                                });
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    // In Rust, capture `::`-scoped function pointers passed by value as call arguments —
    // e.g. `opt.and_then(saved::from_json)`, `items.map(Tabs::from_json)`, `Some(mod::handler)`!
    // Must run BEFORE `is_noise_call(callee)` because `.map`/`.filter`/`Some` are filtered as noise.
    if ctx.language == Language::Rust {
        if let Some(args) = node.child_by_field_id(ctx.ids.f_arguments) {
            for child in args.named_children(cursor) {
                if matches!(ctx.kind_of(child), "scoped_identifier" | "generic_function") {
                    let arg_raw = ctx.text(child).trim();
                    let arg_no_turbo = strip_rust_turbofish(arg_raw);
                    if let Some((alhs, arhs)) = arg_no_turbo.rsplit_once_cc() {
                        let a_callee = arhs.split('<').next().unwrap_or(arhs).trim();
                        // Lowercase tail excludes enum variants (`Option::None`) and ALL_CAPS consts (`BAR_WIDTH`)
                        let is_fn_val = is_ident(a_callee)
                            && !is_noise_call(ctx.language, a_callee)
                            && a_callee
                                .chars()
                                .next()
                                .map(|c| c.is_ascii_lowercase())
                                .unwrap_or(false)
                            && a_callee.chars().any(|c| c.is_ascii_lowercase());
                        if is_fn_val {
                            let alhs_trim = alhs.trim().trim_start_lit("::");
                            let a_recv = if alhs_trim.contains("::")
                                && alhs_trim
                                    .split("::")
                                    .all(|seg| !seg.is_empty() && is_ident(seg))
                            {
                                alhs_trim.to_string()
                            } else if !alhs_trim.contains("::")
                                && is_ident(alhs_trim)
                                && alhs_trim
                                    .chars()
                                    .next()
                                    .map(|c| c.is_ascii_lowercase() || c == '_')
                                    .unwrap_or(false)
                            {
                                format!("{}::", alhs_trim)
                            } else {
                                clean_receiver(alhs)
                            };
                            let a_recv = rust_path_in_file(a_recv, ctx);
                            if !a_recv.is_empty() {
                                ctx.calls.push(ParsedCall {
                                    caller_qualified_name: ctx.current_caller(),
                                    receiver: Some(a_recv),
                                    callee_name: a_callee.to_string(),
                                    line: child.start_position().row + 1,
                                    arg_count: None,
                                    labels: None,
                                });
                            }
                        }
                    }
                }
            }
        }
    }

    let raw_orig = ctx.text(fn_node).trim();
    if raw_orig.is_empty() {
        return;
    }
    // Strip Rust turbofish suffix (`saved::from_json::<Vec<T>>` -> `saved::from_json`)
    // BEFORE `rsplit_once("::")` so the turbofish `::` doesn't swallow the callee name!
    let raw = if ctx.language == Language::Rust {
        strip_rust_turbofish(raw_orig)
    } else {
        raw_orig
    };

    let on_literal = called_on(fn_node, ctx).and_then(|on| literal_receiver(on, ctx));
    let (receiver, callee) = if on_literal.is_some() {
        (None, raw.rsplit('.').next().unwrap_or(raw).trim())
    } else if let Some((lhs, rhs)) = raw.rsplit_once("->") {
        (Some(clean_receiver(lhs)), rhs.trim())
    } else if let Some((lhs, rhs)) = raw.rsplit_once('.') {
        // Go `tt.policy.M()` and `routes[i].M()`, which is `routes[].M()`.
        let go_path = if ctx.language == Language::Go { go_path(lhs.trim()) } else { None };
        (Some(go_path.unwrap_or_else(|| clean_receiver(lhs))), rhs.trim())
    } else if let Some((lhs, rhs)) = raw.rsplit_once_cc() {
        // Preserve `::` scoped module/crate paths (`app_core::store`, `crate::images`,
        // `std::fs`, `super::util`) AND preserve a trailing `::` on single-segment lowercase
        // module prefixes (`state::`, `saved::`, `fs::`) so downstream resolver & `impact`
        // NEVER confuse module calls (`state::zooms_from_json()`) with dot-instance calls (`meta.is_file()`)!
        let lhs_trim = lhs.trim();
        let trimmed_leading = lhs_trim.trim_start_lit("::");
        let is_clean_scoped_path = trimmed_leading.contains("::")
            && trimmed_leading
                .split("::")
                .all(|seg| !seg.is_empty() && is_ident(seg));
        let is_single_mod_ident = !trimmed_leading.contains("::")
            && is_ident(trimmed_leading)
            && trimmed_leading
                .chars()
                .next()
                .map(|c| c.is_ascii_lowercase() || c == '_')
                .unwrap_or(false);
        let recv_str = if is_clean_scoped_path {
            trimmed_leading.to_string()
        } else if is_single_mod_ident {
            format!("{}::", trimmed_leading)
        } else {
            clean_receiver(lhs)
        };
        let recv_str = if ctx.language == Language::Rust { rust_path_in_file(recv_str, ctx) } else { recv_str };
        (Some(recv_str), rhs.trim())
    } else {
        (None, raw)
    };

    // Strip generic turbofish or type args from callee (`foo::<T>` / Go `foo[T]` -> `foo`)
    let callee = callee.split(['<', '[']).next().unwrap_or(callee).trim();
    let lost = receiver.as_deref() == Some("");
    let on = receiver.as_deref().or(on_literal.is_some().then_some(""));
    if callee.is_empty()
        || !is_ident(callee)
        || is_noise_call_with_recv(ctx.language, callee, on) && !is_own_expect(callee, ctx)
    {
        return;
    }
    if ctx.language == Language::Rust && callee == raw_orig && on_literal.is_none() && ctx.is_rust_variable(callee, line) {
        return;
    }
    let recv_clean = receiver.filter(|s| !s.is_empty());
    let recv_clean = on_literal.or(recv_clean).or_else(|| lost.then(|| LOST_RECEIVER.to_string()));
    if matches!(
        ctx.language,
        Language::TypeScript | Language::Tsx | Language::JavaScript
    ) && recv_clean.is_none()
        && matches!(callee, "import" | "super" | "require")
    {
        // `super(...)` calls the parent class constructor: a constructor call like `new Parent()`.
        if callee == "super" {
            if let Some(parent) = js_parent_class(node, ctx) {
                ctx.calls.push(ParsedCall {
                    caller_qualified_name: ctx.current_caller(),
                    receiver: Some("@new".to_string()),
                    callee_name: parent,
                    line,
                    arg_count: None,
                    labels: None,
                });
            }
        }
        return;
    }

    // Cross-stack IPC bridge: Tauri/Electron `invoke<T>("command_name", ...)` -> link directly to command symbol
    if matches!(
        ctx.language,
        Language::TypeScript | Language::Tsx | Language::JavaScript
    ) && callee == "invoke"
    {
        if let Some(args) = node.child_by_field_id(ctx.ids.f_arguments) {
            for child in args.children(cursor) {
                if matches!(ctx.kind_of(child), "string" | "template_string") {
                    let cmd = ctx
                        .text(child)
                        .trim_matches(|c| c == '"' || c == '\'' || c == '`')
                        .trim();
                    if is_ident(cmd) && !is_noise_call(ctx.language, cmd) {
                        ctx.calls.push(ParsedCall {
                            caller_qualified_name: ctx.current_caller(),
                            receiver: None,
                            callee_name: cmd.to_string(),
                            line,
                            arg_count: None,
                            labels: None,
                        });
                    }
                    break;
                }
            }
        }
    }

    // Rust: `me.manifest().contents()`. The receiver is marked as a call (`manifest()`), so that
    // the type of a variable, field or module of that name is not taken for it.
    let recv_clean = match recv_clean {
        Some(r) if ctx.language == Language::Rust && is_rust_method_call_result(raw) => Some(r + "()"),
        r => r,
    };
    let recv_clean = recv_clean.map(|r| with_path(r, called_on(fn_node, ctx), ctx));
    // Go `next(w, r)`: the function in a variable hides one of the package.
    let is_go_local = ctx.language == Language::Go && recv_clean.is_none() && ctx.go_local(callee, line).is_some();
    // `setUp.call(this)`, and not `setUp(1).call(this)`.
    let is_on_name = ctx.language.is_js() && matches!(callee, "call" | "apply" | "bind") && raw.rsplit_once('.').is_some_and(|(on, _)| is_ident(on));
    ctx.calls.push(ParsedCall {
        caller_qualified_name: ctx.current_caller(),
        receiver: recv_clean,
        callee_name: callee.to_string(),
        line,
        arg_count,
        labels: if is_on_name { Some(JS_ON_NAME.into()) } else { is_go_local.then(|| UNTYPED_LOCAL.into()) },
    });
}

/// JS: a call of `call`, `apply` or `bind` on a plain name.
pub(crate) const JS_ON_NAME: &str = "@name";

/// The type that a call of a C++ library names and gives: `dialog->findChild<QLineEdit*>("label")`.
pub(crate) const CPP_GIVEN_TYPE: &str = "@gives:";

fn cpp_given_type<'t>(function: Node<'t>, callee: &str, ctx: &ExtractCtx<'_, 't>) -> Option<Box<str>> {
    if callee != "findChild" {
        return None;
    }
    let text = ctx.text(function);
    let ty = ctx.cpp_type(cpp_template_arg(&text[text.rfind(callee)?..], 0)?, function);
    ty.starts_with(|c: char| c.is_alphabetic()).then(|| format!("{CPP_GIVEN_TYPE}{ty}").into())
}

/// Scan Rust macro `token_tree` children (e.g. `assert!(Guard::from_record(...).is_err())`)
/// because tree-sitter-rust represents macro arguments as opaque token trees rather than `call_expression`.
fn extract_rust_macro_calls(macro_node: Node, ctx: &mut ExtractCtx) {
    let mut cursor = macro_node.walk();
    for child in macro_node.children(&mut cursor) {
        if ctx.kind_of(child) == "token_tree" {
            scan_rust_token_tree(child, ctx);
        }
    }
}

/// What a C macro calls in its body: `#define s_free zfree`, `#define CHECK(x) check_row(x, __LINE__)`. The lines that name
/// the macro make the call, so this one is no caller. It says that the callers of `zfree` are not all known.
fn extract_c_macro_calls(define: Node, ctx: &mut ExtractCtx) {
    let Some(value) = define.child_by_field_id(ctx.ids.f_value) else { return };
    let of = define.child_by_field_id(ctx.ids.f_name).map_or("", |name| ctx.text(name));
    let params = define.child_by_field_id(ctx.ids.f_parameters).map_or("", |params| ctx.text(params));
    let body = ctx.text(value);
    let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let is_space = |c: char| c.is_whitespace() || c == '\\';
    let first = ctx.calls.len();
    let mut at = 0;
    while let Some(c) = body[at..].chars().next() {
        let start = at;
        at += c.len_utf8();
        if c == '"' || c == '\'' {
            let mut escaped = false;
            let end = body[at..].find(|next| {
                let ends = next == c && !escaped;
                escaped = next == '\\' && !escaped;
                ends
            });
            at = end.map_or(body.len(), |end| at + end + 1);
        } else if body[start..].starts_with("//") {
            return;
        }
        if !is_word(c) {
            continue;
        }
        at = body[start..].find(|c| !is_word(c)).map_or(body.len(), |end| start + end);
        let (name, behind) = (&body[start..at], body[at..].trim_start_matches(is_space));
        let front = body[..start].trim_end_matches(is_space);
        let (before, scope) = c_macros::cut_scope(front);
        if matches!(name, "__attribute__" | "__declspec" | "_Pragma" | "__pragma") {
            let mut depth = 0;
            let end = body[at..].find(|c| {
                depth += i32::from(c == '(') - i32::from(c == ')');
                c == ')' && depth == 0
            });
            at = end.map_or(body.len(), |end| at + end);
            continue;
        }
        let is_all = front.is_empty() && behind.is_empty();
        // `a##b(x)` is another name, and `int next(void)` or `void Row::next()` a declaration.
        let is_declared = c_macros::is_type_word(c_macros::last_word(before).1);
        let is_param = |name: &str| !name.is_empty() && params.split(|c| !is_word(c)).any(|param| param == name);
        if c.is_ascii_digit()
            || !(behind.starts_with('(') || is_all)
            || before.ends_with('#')
            || behind.starts_with("##")
            || is_declared
            || is_param(name)
            || matches!(name, "if" | "for" | "while" | "switch" | "return" | "sizeof" | "defined" | "typeof" | "__typeof__" | "alignof" | "decltype" | "catch" | "noexcept")
        {
            continue;
        }
        let is_member = before.ends_with("->") || before.ends_with('.') && !before.ends_with("..");
        let line = value.start_position().row + 1 + body[..start].matches('\n').count();
        if ctx.calls[first..].iter().any(|call| call.callee_name == name && call.line == line) {
            continue;
        }
        ctx.calls.push(ParsedCall {
            caller_qualified_name: "<module>".to_string(),
            receiver: Some(match scope.filter(|scope| !is_param(scope)) {
                _ if is_member => format!("{}{of}", c_macros::MEMBER),
                Some(scope) => format!("{}{of}::{scope}", c_macros::CALL),
                None => format!("{}{of}", c_macros::CALL),
            }),
            callee_name: name.to_string(),
            line,
            arg_count: None,
            labels: None,
        });
    }
}

/// At the start of `ParsedCall::labels`, with a `:` before those: the function around the call has the same name and makes
/// it each time it runs. It would never end if that were a call of itself.
pub(crate) const NOT_ITSELF: char = '!';

/// A receiver the parser has no name for: `[a, b].map(..)` in a Rust macro. The call is one of a
/// value of unknown type, not one of a bare name.
pub(crate) const LOST_RECEIVER: &str = "@lost";

/// The receiver of a Kotlin call on `messages[0]`, which is not of the type of the list.
pub(crate) const ELEMENT_RECEIVER: &str = "@element";

/// A receiver that is a literal, with its type: `@lit:str` for `"a".into_url()`.
pub(crate) const LITERAL_RECEIVER: &str = "@lit:";
/// PHP: what follows is the namespace of the function that is called (`\\A\\f()`: `A`).
pub(crate) const PHP_NAMESPACE: &str = "@ns:";

fn without_brackets<'t>(mut node: Node<'t>, ctx: &ExtractCtx<'_, 't>) -> Node<'t> {
    while let Some(inner) = node.named_child(0).filter(|_| ctx.kind_of(node) == "parenthesized_expression") {
        node = inner;
    }
    node
}

/// Go: a method that is called through its type has the value as its first argument: `(*Store).Put(s, key)`, `io.Closer.Close(c)`.
fn may_be_on_go_type<'t>(call: Node<'t>, ctx: &ExtractCtx<'_, 't>) -> bool {
    let Some(on) = call.child_by_field_id(ctx.ids.f_function).and_then(|function| called_on(function, ctx)) else { return false };
    let on = ctx.text(on).trim_matches(['(', ')', ' ']);
    let (first, last) = (on.trim_start_matches('*'), on.rsplit('.').next().unwrap_or(on));
    let first = first.split(|c: char| !(c.is_alphanumeric() || c == '_')).next().unwrap_or(first);
    (on.starts_with('*') || last.starts_with(char::is_uppercase)) && ctx.go_variable(first, call.start_position().row + 1).is_none()
}

/// What the member behind `function` in a call is a member of: `a` in `a.b()`.
fn called_on<'t>(function: Node<'t>, ctx: &ExtractCtx<'_, 't>) -> Option<Node<'t>> {
    let member = match ctx.kind_of(function) {
        "generic_function" => function.child_by_field_id(ctx.ids.f_function)?,
        _ => function,
    };
    match ctx.kind_of(member) {
        "field_expression" => member.child_by_field_id(ctx.ids.f_value),
        "member_expression" | "attribute" => member.child_by_field_id(ctx.ids.f_object),
        "selector_expression" => member.child_by_field_id(ctx.ids.f_operand),
        _ => None,
    }
}

/// Between the last name of a receiver and the path to its value: `store\u{1f}self.app.store`. Nothing
/// follows when a step of the path has no name.
pub(crate) const RECEIVER_PATH: char = '\u{1f}';

/// JS, Python, Kotlin: a field `@ret:clone` holds the type that `clone()` returns, where only its body tells.
pub(crate) const RETURNED: &str = "@ret:";

/// `return new Store()`, `return this`: what the function around it gives.
fn record_returned<'t>(value: Option<Node<'t>>, ctx: &mut ExtractCtx<'_, 't>) {
    let is_fn = |kind: &str| {
        matches!(
            kind,
            "arrow_function" | "function_expression" | "generator_function" | "function_declaration" | "generator_function_declaration"
                | "method_definition" | "function_definition" | "lambda"
        )
    };
    let Some(&(fn_id, _)) = ctx.fn_nodes.last().filter(|(id, _)| !ctx.js_entries.contains(id)) else { return };
    // The one of a closure is none of the indexed function around it.
    let mut function = None;
    for &(outer, ..) in ctx.ancestors.iter().rev() {
        if is_fn(ctx.kind_of(outer)) && function.replace(outer).is_some() {
            return;
        }
        if outer.id() == fn_id {
            break;
        }
    }
    let is_open = function.is_some_and(|function| function.child_by_field_id(ctx.ids.f_return_type).is_none());
    let Some(value) = value.filter(|value| is_open && !matches!(ctx.kind_of(*value), "null" | "undefined" | "none")) else { return };
    let ty = value_type(value, ctx).and_then(|ty| match ty.strip_prefix(VALUE_PATH) {
        // Any other start means something in this file only.
        Some(path) => {
            let first = path.split('.').next().unwrap_or(path);
            match first.strip_suffix("()") {
                Some("cls") => Some(format!("{VALUE_PATH}self{}", &path[first.len()..])),
                Some(class) if first.len() == path.len() && class.starts_with(|c: char| c.is_ascii_uppercase()) => Some(class.to_string()),
                _ => (matches!(first, "this" | "self" | "cls") || first.starts_with('=')).then_some(ty),
            }
        }
        None => (!ty.starts_with('@')).then_some(ty),
    });
    // What it gives is not known.
    let ty = ty.filter(|ty| ty != "Promise");
    let all = ctx.returned.entry(ctx.active_fn_stack.last().cloned().unwrap_or_default()).or_insert_with(|| ty.clone());
    if *all != ty {
        *all = None;
    }
}

/// What a TypeScript function gives that returns a type parameter, with the bound of that parameter:
/// `create<T extends App>(module: any): Promise<T>`. With `=` for `:` the first argument tells it
/// too: `get<T>(token: Type<T>): T`.
pub(crate) const GIVEN_TYPE: &str = "@given";

/// The type that a call names: `Store` for `app.get<Store>(..)`, `:Store` for `app.get(Store)`.
fn js_given_type(call: Node, ctx: &ExtractCtx) -> Option<String> {
    if !ctx.language.is_js() {
        return None;
    }
    let types = call.child_by_field_name("type_arguments");
    let given = match types {
        Some(types) => types.named_child(0)?,
        None => call.child_by_field_id(ctx.ids.f_arguments)?.named_child(0).filter(|first| ctx.kind_of(*first) == "identifier")?,
    };
    let name = ctx.text(given).split('<').next()?.trim();
    let is_type = is_ident(name) && name.starts_with(|c: char| c.is_ascii_uppercase());
    is_type.then(|| format!("{}{name}", if types.is_some() { "" } else { ":" }))
}

/// The field that names what an iterator gives: `type Item = Ignore;`.
pub(crate) const RUST_ITEM: &str = "@item";
/// The same with the name of a type parameter behind it, for what the parameter is in an `impl` of the type. Only until the
/// end of the file (`bind_rust_parameters`).
const RUST_PARAMETER: &str = "<";
/// The same with the name of a method behind it: in `impl Env for Command { fn env(self) -> Self { self.env() } }` the type
/// has an `env` itself.
pub(crate) const RUST_OWN: &str = "@own:";

/// The field that names the type whose members a value has too: `type Target = UnitInner;`.
pub(crate) const RUST_DEREF: &str = "@deref";

/// The receiver with the path to its value (`RECEIVER_PATH`), unless it is just a name.
fn with_path(receiver: String, on: Option<Node>, ctx: &ExtractCtx) -> String {
    let is_known = matches!(ctx.language, Language::Rust | Language::Python | Language::Go) || ctx.language.is_js();
    if !is_known || receiver.starts_with(['@', '"']) || receiver == "super" {
        return receiver;
    }
    match on.and_then(|on| receiver_path(on, ctx)) {
        // `this[kStore]` is not `this`.
        Some(path) if receiver == "this" && path.ends_with(']') => LOST_RECEIVER.to_string(),
        Some(path) => {
            // `new App().store` is not `App`. `new App().setPath()` mostly is.
            let last = path.rsplit_once('.').map(|(_, last)| last).filter(|last| ctx.language.is_js() && !last.ends_with([')', ']']) && !last.starts_with('@'));
            format!("{}{RECEIVER_PATH}{path}", last.unwrap_or(&receiver))
        }
        None => receiver,
    }
}

/// Go: the value before `.M()` when it is more than a variable and its fields. `UNTYPED_LOCAL` when nothing is known of it, or of the
/// variable: no package of that name is meant.
fn go_receiver_path(on: Node, ctx: &ExtractCtx) -> Option<String> {
    let text = ctx.text(on);
    let unknown = UNTYPED_LOCAL.to_string();
    if go_path(text).is_none() {
        return Some(go_value(on, ctx).unwrap_or(unknown));
    }
    let first = &text[..text.find(['.', '[']).unwrap_or(text.len())];
    ctx.go_variable(first, on.start_position().row + 1).filter(String::is_empty).map(|_| unknown)
}

fn receiver_path(on: Node, ctx: &ExtractCtx) -> Option<String> {
    if ctx.language == Language::Go {
        return go_receiver_path(on, ctx);
    }
    let mut at = on;
    loop {
        at = match ctx.kind_of(at) {
            "parenthesized_expression" | "await" | "await_expression" | "non_null_expression" | "try_expression"
            | "reference_expression" | "unary_expression" => at.named_child(at.named_child_count().checked_sub(1)? as u32)?,
            "attribute" | "member_expression" | "field_expression" => return Some(value_path(at, ctx).unwrap_or_default()),
            "index_expression" | "struct_expression" if ctx.language == Language::Rust => return Some(value_path(at, ctx).unwrap_or_default()),
            "subscript_expression" => return Some(value_path(at, ctx).unwrap_or_else(|| "[]".to_string())),
            "call" | "call_expression" => {
                let function = at.child_by_field_id(ctx.ids.f_function)?;
                match (called_on(function, ctx), ctx.kind_of(function)) {
                    // `x.unwrap().run()` is a call on `x`.
                    (Some(value), _) if ctx.language == Language::Rust && called_name(function, ctx).is_some_and(rust_step_is_same_value) => value,
                    _ => return Some(value_path(at, ctx).unwrap_or_default()),
                }
            }
            _ => return None,
        };
    }
}

/// The name of the member behind `function` in a call: `b` in `a.b()`.
fn called_name<'a, 't>(function: Node<'t>, ctx: &ExtractCtx<'a, 't>) -> Option<&'a str> {
    let member = match ctx.kind_of(function) {
        "generic_function" => function.child_by_field_id(ctx.ids.f_function)?,
        _ => function,
    };
    let name = match ctx.kind_of(member) {
        "field_expression" => member.child_by_field_id(ctx.ids.f_field)?,
        "member_expression" => member.child_by_field_id(ctx.ids.f_property)?,
        "attribute" => member.child_by_field_id(ctx.ids.f_attribute)?,
        _ => return None,
    };
    let is_part = |name: &str| ctx.language == Language::Rust && name.bytes().all(|b| b.is_ascii_digit());
    Some(ctx.text(name).trim().trim_start_matches('#')).filter(|name| is_ident(name) || is_part(name))
}

/// The path to a value, step by step: `self.app.store()`. `None` when a step has no name.
fn value_path(value: Node, ctx: &ExtractCtx) -> Option<String> {
    let mut steps: Vec<String> = Vec::new();
    let mut at = value;
    for _ in 0..80 {
        // `project().file(..).file(..).file(..)`: a third one gives the same as the second.
        if let [.., a, b, c] = steps.as_slice() {
            if a == b && b == c {
                steps.pop();
            }
        }
        if steps.len() > 9 {
            return None;
        }
        at = match ctx.kind_of(at) {
            "identifier" | "self" | "this" => {
                steps.push(ctx.text(at).trim().to_string());
                break;
            }
            "parenthesized_expression" | "await" | "await_expression" | "non_null_expression" | "try_expression"
            | "reference_expression" => at.named_child(at.named_child_count().checked_sub(1)? as u32)?,
            "unary_expression" if ctx.language == Language::Rust => at.named_child(0)?,
            // `list[0]` is an element, `list[1..]` a list.
            "index_expression" if ctx.language == Language::Rust => {
                if at.named_child(1).is_some_and(|index| ctx.kind_of(index) != "range_expression") {
                    steps.push("[]".to_string());
                }
                at.named_child(0)?
            }
            // `mixers[0]` is no `Array`.
            "subscript_expression" if ctx.language.is_js() => {
                steps.push("[]".to_string());
                at.named_child(0)?
            }
            "struct_expression" | "type_cast_expression" => {
                let ty = at.child_by_field_id(if ctx.kind_of(at) == "struct_expression" { ctx.ids.f_name } else { ctx.ids.f_type })?;
                // `Message::Fixing { .. }` is a `Message`.
                let is_case = |path: &str| path.rsplit("::").next().is_some_and(|name| name.starts_with(|c: char| c.is_ascii_uppercase()));
                let written = ctx.text(ty);
                let ty = written.rsplit_once("::").map(|(path, _)| path).filter(|path| is_case(path)).unwrap_or(written);
                let ty = rust_local_type(ty, ctx);
                if ty.is_empty() {
                    return None;
                }
                steps.push(format!("={ty}"));
                break;
            }
            "attribute" | "member_expression" | "field_expression" => {
                steps.push(called_name(at, ctx)?.to_string());
                called_on(at, ctx)?
            }
            // `new Matrix3()` is what a call of the class gives.
            "new_expression" => {
                let class = at.child_by_field_id(ctx.ids.f_constructor)?;
                steps.push(match ctx.text(class) {
                    "this.constructor" => "this".to_string(),
                    // It has the members of any other value.
                    "Proxy" => return None,
                    name if ctx.kind_of(class) == "identifier" => format!("{name}()"),
                    _ => return None,
                });
                break;
            }
            "call" | "call_expression" => {
                let mut function = at.child_by_field_id(ctx.ids.f_function)?;
                // TypeScript: `await app.get<Store>()` is read as `(await app.get)<Store>()`.
                if ctx.kind_of(function) == "await_expression" {
                    function = function.named_child(0)?;
                }
                if let Some(on) = called_on(function, ctx) {
                    let name = called_name(function, ctx)?;
                    // `err.downcast_ref::<GitError>()`
                    let given = function.child_by_field_name("type_arguments").filter(|_| {
                        ctx.language == Language::Rust && matches!(name, "downcast_ref" | "downcast_mut" | "downcast" | "parse" | "collect")
                    });
                    if let Some(given) = given {
                        let ty = rust_local_type(ctx.text(given.named_child(0)?), ctx);
                        if ty.is_empty() {
                            return None;
                        }
                        steps.push(format!("={ty}"));
                        break;
                    }
                    if let Some(given) = js_given_type(at, ctx) {
                        steps.push(format!("@{given}"));
                    }
                    steps.push(format!("{name}()"));
                    on
                } else {
                    if ctx.kind_of(function) == "generic_function" {
                        function = function.child_by_field_id(ctx.ids.f_function)?;
                    }
                    let name = ctx.text(function).trim();
                    if !matches!(ctx.kind_of(function), "identifier" | "scoped_identifier") || !name.split("::").all(is_ident) {
                        return None;
                    }
                    if ctx.language == Language::Rust && rust_wraps(name) {
                        at = at.child_by_field_id(ctx.ids.f_arguments)?.named_child(0)?;
                        continue;
                    }
                    steps.push(format!("{name}()"));
                    break;
                }
            }
            _ => return None,
        };
    }
    steps.reverse();
    let path = steps.join(".");
    (path.len() <= 120).then_some(path)
}

/// `receiver_path` in the arguments of a macro, where the parser has no syntax tree.
fn rust_path_in_text(on: &str) -> Option<String> {
    let mut path = String::new();
    let mut depth = 0;
    for c in on.trim_start_matches(['&', '*', '!']).chars() {
        match c {
            '(' | '[' | '{' => {
                depth += 1;
                if depth == 1 {
                    path.push_str(if c == '[' { "." } else { "" });
                    path.push(c);
                }
            }
            ')' | ']' | '}' => {
                depth -= 1;
                if depth == 0 {
                    path.push(c);
                }
            }
            '?' => {}
            _ if depth > 0 || c.is_whitespace() => {}
            _ => path.push(c),
        }
    }
    while let Some(before) = path.strip_suffix("()").and_then(|path| path.rsplit_once('.')).filter(|(_, step)| rust_step_is_same_value(step)) {
        path = before.0.to_string();
    }
    if !path.contains(['.', '(']) {
        return None;
    }
    let is_step = |step: &str| step == "[]" || step.strip_suffix("()").unwrap_or(step).split("::").all(is_ident);
    Some(if path.split('.').all(is_step) && path.len() <= 120 { path } else { String::new() })
}

/// `this.store` and `this.app.store` with `this`, which the receiver leaves out (`RECEIVER_PATH`).
fn with_own_path(receiver: String, written: &str) -> String {
    let member = written.trim().trim_start_matches('$').strip_prefix("this").map(|rest| rest.trim_start_matches(['-', '>', '.', '?', '!']));
    let is_path = || receiver.split('.').all(is_ident);
    match member {
        Some(member) if member == receiver && is_path() || member.replace("->", ".") == receiver && is_path() => {
            format!("{receiver}{RECEIVER_PATH}this.{receiver}")
        }
        _ => receiver,
    }
}

/// `LITERAL_RECEIVER` with the type of the literal that a member is called on. Rust types without a
/// name have those that `rust_owner_name` gives them.
fn literal_receiver(on: Node, ctx: &ExtractCtx) -> Option<String> {
    let mut on = on;
    while ctx.kind_of(on) == "parenthesized_expression" && on.named_child_count() == 1 {
        on = on.named_child(0)?;
    }
    let kind = ctx.kind_of(on);
    let ty = match ctx.language {
        Language::Rust => match kind {
            "string_literal" | "raw_string_literal" => "str",
            "tuple_expression" => "tuple",
            "array_expression" => "slice",
            _ => return None,
        },
        Language::Python => match kind {
            "string" | "concatenated_string" if !ctx.text(on).starts_with(['b', 'B']) => "str",
            "list" | "list_comprehension" => "list",
            "dictionary" => "dict",
            _ => return None,
        },
        Language::TypeScript | Language::Tsx | Language::JavaScript | Language::Ruby => match kind {
            "string" | "template_string" | "heredoc_beginning" => "String",
            "array" => "Array",
            "hash" => "Hash",
            _ => return None,
        },
        Language::Java | Language::Kotlin | Language::Swift => match kind {
            "string_literal" | "multiline_string_literal" | "line_string_literal" | "multi_line_string_literal"
            | "raw_string_literal" => "String",
            _ => return None,
        },
        Language::CSharp => match kind {
            "string_literal" | "verbatim_string_literal" | "raw_string_literal" | "interpolated_string_expression" => "string",
            _ => return None,
        },
        _ => return None,
    };
    Some(format!("{LITERAL_RECEIVER}{ty}"))
}

/// Whether a Rust receiver is the path of a module: `crate::`, `super::util`, `convert::`, not that
/// of a type (`crate::Shell`, `i64::`).
pub(crate) fn is_rust_module_path(receiver: &str) -> bool {
    receiver.contains("::") && {
        let path = receiver.strip_suffix("::").unwrap_or(receiver);
        let last = path.rsplit("::").next().unwrap_or("");
        path.split("::").all(is_ident)
            && last.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
            && !matches!(
                last,
                "str" | "char" | "bool" | "u8" | "u16" | "u32" | "u64" | "u128" | "usize" | "i8" | "i16" | "i32" | "i64"
                    | "i128" | "isize" | "f32" | "f64"
            )
    }
}

/// A module path as it is written outside the inline modules of the file: in `mod tests { .. }`
/// `super::` is the file itself.
fn rust_path_in_file(path: String, ctx: &ExtractCtx) -> String {
    if !path.starts_with("super::") || !is_rust_module_path(&path) {
        return path;
    }
    let path = rust_path_from_file(&path, rust_modules_around(ctx));
    if path.contains("::") { path } else { path + "::" }
}

/// How many modules inside the file are around the current node.
fn rust_modules_around(ctx: &ExtractCtx) -> usize {
    ctx.ancestors.iter().filter(|(node, ..)| ctx.kind_of(*node) == "mod_item").count()
}

/// The path without the `super` that only leads out of the `inside` modules of the file itself.
fn rust_path_from_file(path: &str, inside: usize) -> String {
    let modules: Vec<&str> = path.strip_suffix("::").unwrap_or(path).split("::").collect();
    let outward = modules.iter().take_while(|m| **m == "super").count();
    match &modules[outward.min(inside)..] {
        [] => "self".to_string(),
        rest if rest[0] == "super" || inside == 0 => rest.join("::"),
        rest => format!("self::{}", rest.join("::")),
    }
}

/// The receiver of the call whose name is token `i` of a macro, read from the tokens before it as
/// `extract_call` reads it from a call outside of a macro, and the token of the call that made it.
fn rust_macro_receiver(tokens: &[Node], i: usize, ctx: &ExtractCtx) -> (Option<String>, Option<usize>) {
    if i < 2 {
        return (None, None);
    }
    let is = |k: usize, t: &str| ctx.text(tokens[k]) == t;
    let kind = |k: usize| ctx.kind_of(tokens[k]);
    let name = |k: usize| matches!(kind(k), "identifier" | "self" | "super" | "crate" | "primitive_type");
    if is(i - 1, "::") {
        let mut from = i;
        while from >= 2 && is(from - 1, "::") && name(from - 2) {
            from -= 2;
        }
        if from == i {
            return (None, None);
        }
        let path: Vec<&str> = (from..i).step_by(2).map(|k| ctx.text(tokens[k])).collect();
        let is_module = path.len() == 1 && path[0].starts_with(|c: char| c.is_ascii_lowercase() || c == '_');
        let path = path.join("::") + if is_module { "::" } else { "" };
        return (Some(rust_path_in_file(path, ctx)), None);
    }
    if !is(i - 1, ".") {
        return (None, None);
    }
    let lost = || (Some(LOST_RECEIVER.to_string()), None);
    // `gctx.shell()?.out()`: back over names, brackets and `?` to where the value starts.
    let mut from = i - 1;
    let mut on_call = None;
    loop {
        let end = from;
        while from > 0 && (is(from - 1, "?") || kind(from - 1) == "token_tree") {
            from -= 1;
        }
        let brackets = from < end;
        // `vec![1, 2].len()`: a macro makes the value.
        if brackets && from > 0 && is(from - 1, "!") {
            return lost();
        }
        if from > 0 && (name(from - 1) || kind(from - 1).ends_with("_literal")) {
            from -= 1;
            if brackets && on_call.is_none() && end == i - 1 {
                on_call = Some(from);
            }
        } else if from + 1 == end && end == i - 1 {
            // `(name, version).to_id()`
            let list = tokens[from];
            let mut cursor = list.walk();
            let ty = match ctx.text(list).as_bytes().first() {
                Some(b'(') if list.children(&mut cursor).any(|t| ctx.kind_of(t) == ",") => "tuple",
                Some(b'[') => "slice",
                _ => return lost(),
            };
            return (Some(format!("{LITERAL_RECEIVER}{ty}")), None);
        }
        if from < end && from >= 2 && (is(from - 1, ".") || is(from - 1, "::")) {
            from -= 1;
            continue;
        }
        break;
    }
    if from >= i - 1 {
        return lost();
    }
    if from + 2 == i && matches!(kind(from), "string_literal" | "raw_string_literal") {
        return (Some(format!("{LITERAL_RECEIVER}str")), None);
    }
    let raw = &ctx.source[tokens[from].start_byte()..tokens[i].end_byte()];
    let on = raw.rsplit_once('.').map_or("", |(on, _)| on);
    let recv = clean_receiver(on);
    if recv.is_empty() {
        return lost();
    }
    let is_call = is_rust_method_call_result(raw);
    let recv = if is_call { recv + "()" } else { recv };
    let recv = match rust_path_in_text(on).filter(|path| is_call || !path.contains("::")) {
        Some(path) => format!("{recv}{RECEIVER_PATH}{path}"),
        None => recv,
    };
    (Some(recv), on_call.filter(|_| is_call))
}

fn scan_rust_token_tree(tt: Node, ctx: &mut ExtractCtx) {
    let mut children: Vec<Node> = Vec::new();
    let mut cursor = tt.walk();
    for ch in tt.children(&mut cursor) {
        children.push(ch);
    }

    bind_rust_macro_closure_params(&children, ctx);
    // The calls of this token list: token of the name, place in `ctx.calls`.
    let mut made: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < children.len() {
        let ch = children[i];
        if ctx.kind_of(ch) == "token_tree" {
            scan_rust_token_tree(ch, ctx);
            i += 1;
            continue;
        }
        // Check if `children[i]` is an identifier followed by a `token_tree` starting with `(`
        // OR turbofish `::<...>` followed by `(`
        if ctx.kind_of(ch) == "identifier" {
            let mut next_call_idx: Option<usize> = None;
            if let Some(ntt) = children.get(i + 1).copied() {
                if ctx.kind_of(ntt) == "token_tree" && ctx.text(ntt).starts_with('(') {
                    next_call_idx = Some(i + 1);
                } else if ctx.text(ntt).trim() == "::" {
                    // Scan past `< ... >` turbofish type arguments to check for trailing `(...)`
                    if children.get(i + 2).map(|n| ctx.text(*n).trim() == "<").unwrap_or(false) {
                        let mut depth = 0i32;
                        let mut j = i + 2;
                        while j < children.len() {
                            let t = ctx.text(children[j]).trim();
                            if t == "<" {
                                depth += 1;
                            } else if t == ">" {
                                depth -= 1;
                                if depth == 0 {
                                    if let Some(after) = children.get(j + 1).copied() {
                                        if ctx.kind_of(after) == "token_tree" && ctx.text(after).starts_with('(') {
                                            next_call_idx = Some(j + 1);
                                        }
                                    }
                                    break;
                                }
                            } else if t == ">>" {
                                depth -= 2;
                                if depth <= 0 {
                                    if let Some(after) = children.get(j + 1).copied() {
                                        if ctx.kind_of(after) == "token_tree" && ctx.text(after).starts_with('(') {
                                            next_call_idx = Some(j + 1);
                                        }
                                    }
                                    break;
                                }
                            }
                            j += 1;
                        }
                    }
                }
            }
            if let Some(call_idx) = next_call_idx {
                let ntt = children[call_idx];
                let callee = ctx.text(ch).trim();
                let bare = i == 0 || !matches!(ctx.text(children[i - 1]), "." | "::");
                let is_noise = match bare {
                    true => is_noise_call_with_recv(ctx.language, callee, None) || ctx.is_rust_variable(callee, ch.start_position().row + 1),
                    false => is_noise_call(ctx.language, callee),
                };
                if is_ident(callee) && !is_noise && !is_rust_keyword(callee) {
                    let (receiver, on_call) = rust_macro_receiver(&children, i, ctx);
                    let parsed = ParsedCall {
                        caller_qualified_name: ctx.current_caller(),
                        receiver,
                        callee_name: callee.to_string(),
                        line: ch.start_position().row + 1,
                        arg_count: None,
                        labels: None,
                    };
                    // `a.b().c()` is recorded as `c` and then `b`, as outside of a macro.
                    let at = on_call.and_then(|k| made.iter().find(|(t, _)| *t == k)).map_or(ctx.calls.len(), |(_, n)| *n);
                    made.push((i, at));
                    ctx.calls.insert(at, parsed);
                }
                // Also recurse into the argument list `(...)` for nested calls!
                scan_rust_token_tree(ntt, ctx);
                i = call_idx + 1;
                continue;
            }
            // Capture UpperCamelCase domain type/enum/action references inside macro token trees
            let ident = ctx.text(ch).trim();
            emit_rust_type_ref(ident, ch.start_position().row + 1, ctx);
        }
        i += 1;
    }
}

/// A closure in macro tokens (`rgtest!(name, |dir: Dir, mut cmd: TestCommand| { .. })`): its
/// typed parameters bind like locals, so `cmd.args(..)` in the body is typed `TestCommand`.
fn bind_rust_macro_closure_params(children: &[Node], ctx: &mut ExtractCtx) {
    let mut i = 0;
    while i < children.len() {
        let opens = ctx.text(children[i]).trim() == "|"
            && (i == 0 || matches!(ctx.text(children[i - 1]).trim(), "," | "move" | "("));
        if !opens {
            i += 1;
            continue;
        }
        let Some(close) = (i + 1..children.len()).find(|&j| ctx.text(children[j]).trim() == "|") else {
            return;
        };
        let toks: Vec<&str> = children[i + 1..close].iter().map(|n| ctx.text(*n).trim()).collect();
        for param in toks.split(|t| *t == ",") {
            let param: Vec<&str> = param.iter().copied().filter(|t| !matches!(*t, "mut" | "&")).collect();
            if let [var, ":", ty @ ..] = param.as_slice() {
                // `Type` or `path::Type`, no generics or tuples.
                let ty_ok = !ty.is_empty() && ty.iter().all(|t| *t == "::" || is_ident(t));
                let last = ty.last().copied().unwrap_or("");
                if ty_ok && is_ident(var) && last.starts_with(|c: char| c.is_ascii_uppercase()) {
                    // Each `rgtest!(..)` of a file repeats `cmd: TestCommand`: store it once.
                    let scope = ctx.current_caller();
                    let bound = ctx.local_binding_index.get(&scope).and_then(|names| names.get(*var));
                    let same = bound.is_some_and(|&at| ctx.type_at_walk(at).is_some_and(|ty| ty == last));
                    if !same {
                        ctx.bind_local(var, last.to_string());
                    }
                }
            }
        }
        i = close + 1;
    }
}

/// The labels of the use of a trait in `impl Trait for Type`, in front of the type.
pub(crate) const RUST_IMPL: &str = "impl ";

fn is_ignored_rust_type_ref(name: &str) -> bool {
    if name.len() < 3 {
        return true;
    }
    let Some(first) = name.chars().next() else {
        return true;
    };
    if !first.is_ascii_uppercase() {
        return true;
    }
    // Skip ALL_CAPS constants unless mixed-case (we still catch PascalCase types/enums/actions)
    if name.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_') {
        return true;
    }
    matches!(
        name,
        "Self"
            | "String"
            | "Vec"
            | "Option"
            | "Result"
            | "Box"
            | "Arc"
            | "Rc"
            | "Cell"
            | "RefCell"
            | "Mutex"
            | "RwLock"
            | "Path"
            | "PathBuf"
            | "OsStr"
            | "OsString"
            | "Duration"
            | "Instant"
            | "SystemTime"
            | "HashMap"
            | "HashSet"
            | "BTreeMap"
            | "BTreeSet"
            | "VecDeque"
            | "Cow"
            | "Pin"
            | "Future"
            | "PhantomData"
            | "Error"
            | "Display"
            | "Debug"
            | "Clone"
            | "Copy"
            | "Send"
            | "Sync"
            | "Sized"
            | "Unpin"
            | "Default"
            | "Drop"
            | "PartialEq"
            | "Eq"
            | "PartialOrd"
            | "Ord"
            | "Hash"
            | "Iterator"
            | "IntoIterator"
            | "Into"
            | "From"
            | "TryFrom"
            | "TryInto"
            | "AsRef"
            | "AsMut"
            | "Deref"
            | "DerefMut"
            | "Fn"
            | "FnMut"
            | "FnOnce"
            | "Some"
            | "None"
            | "Ok"
            | "Err"
            | "Ordering"
            | "Serialize"
            | "Deserialize"
            | "Value"
            | "Context"
            | "Window"
            | "App"
            | "Entity"
            | "SharedString"
            // Common TS/JS/Python/Go stdlib & builtin type noise
            | "Promise"
            | "Array"
            | "Record"
            | "Partial"
            | "Required"
            | "Readonly"
            | "Pick"
            | "Omit"
            | "Exclude"
            | "Extract"
            | "ReturnType"
            | "Parameters"
            | "Map"
            | "Set"
            | "WeakMap"
            | "WeakSet"
            | "Date"
            | "RegExp"
            | "Object"
            | "Function"
            | "Symbol"
            | "Number"
            | "Boolean"
            | "BigInt"
            | "Uint8Array"
            | "Buffer"
            | "HTMLElement"
            | "Element"
            | "Event"
            | "Response"
            | "Request"
            | "Headers"
            | "Optional"
            | "List"
            | "Dict"
            | "Tuple"
            | "Union"
            | "Any"
            | "Callable"
            | "Sequence"
            | "Iterable"
            | "Mapping"
            | "Type"
            | "ClassVar"
            | "Final"
            | "Literal"
            | "Exception"
            | "BaseException"
            | "ValueError"
            | "TypeError"
            | "KeyError"
            | "AttributeError"
            | "RuntimeError"
            | "NotImplementedError"
            | "OSError"
            | "IOError"
            | "StopIteration"
            | "FileNotFoundError"
            | "Time"
            | "Reader"
            | "Writer"
            | "Closer"
    )
}

fn emit_rust_type_ref(name: &str, line: usize, ctx: &mut ExtractCtx) {
    emit_type_ref(name, None, line, ctx);
}

/// `impl Matcher for RegexMatcher`: the type has the trait as a base, and the use of the trait says of which type.
fn emit_rust_impl(of: Node, class: String, ctx: &mut ExtractCtx) {
    let mut last = of;
    while let Some(part) = match ctx.kind_of(last) {
        "generic_type" => last.child_by_field_name("type"),
        "scoped_type_identifier" => last.child_by_field_name("name"),
        _ => None,
    } {
        last = part;
    }
    let (path, name) = (ctx.text(of).trim_start_matches("::"), ctx.text(last));
    let is_library = ["std::", "core::", "alloc::"].iter().any(|library| path.starts_with(library));
    if is_library || !is_ident(name) || is_ignored_rust_type_ref(name) {
        return;
    }
    let line = last.start_position().row + 1;
    emit_type_ref(name, Some(&format!("{RUST_IMPL}{class}")), line, ctx);
    ctx.extension_bases.push((class, name.to_string()));
    let caller = ctx.current_caller();
    ctx.seen_type_refs.insert((caller, name.to_string(), line));
}

/// `package`: that of a Go type (`caddyhttp.Handler`), as the labels of the call. In Rust the type that an `impl` gives
/// the trait, after `RUST_IMPL`.
fn emit_type_ref(name: &str, package: Option<&str>, line: usize, ctx: &mut ExtractCtx) {
    let clean = name.split('<').next().unwrap_or(name).trim();
    if !is_ident(clean) || is_ignored_rust_type_ref(clean) {
        return;
    }
    let caller = ctx.current_caller();
    let full = package.map_or_else(|| clean.to_string(), |package| format!("{package}/{clean}"));
    if ctx.seen_type_refs.insert((caller.clone(), full, line)) {
        ctx.calls.push(ParsedCall {
            caller_qualified_name: caller,
            receiver: Some("@type".to_string()),
            callee_name: clean.to_string(),
            line,
            arg_count: None,
            labels: package.map(Into::into),
        });
    }
}

/// Extract Rust type/struct/enum/action usages (`TreeUndo { ... }`, `TreeUndo::Delete`,
/// `|_: &OpenNote, ...|`, `Vec<TreeUndo>`) as `@type` references so `ripgraph impact`
/// answers cross-file "who uses this type/enum/action?" with exact enclosing functions and lines.
fn extract_rust_type_ref<'a, 't>(node: Node<'t>, kind: &str, ctx: &mut ExtractCtx<'a, 't>) {
    let line = node.start_position().row + 1;
    match kind {
        "struct_expression" => {
            if let Some(name_node) = node.child_by_field_id(ctx.ids.f_name) {
                let raw = ctx.text(name_node).trim();
                for seg in raw.split("::") {
                    emit_rust_type_ref(seg, line, ctx);
                }
            }
        }
        "tuple_struct_pattern" | "struct_pattern" => {
            if let Some(ty_node) = node.child_by_field_id(ctx.ids.f_type) {
                let raw = ctx.text(ty_node).trim();
                for seg in raw.split("::") {
                    emit_rust_type_ref(seg, line, ctx);
                }
            }
        }
        "scoped_identifier" => {
            // Skip `use ...;` declarations (handled by Layer 1 imports)
            let mut cur = ctx.parent_of(node);
            while let Some(p) = cur {
                if ctx.kind_of(p) == "use_declaration" {
                    return;
                }
                if matches!(ctx.kind_of(p), "function_item" | "block" | "impl_item" | "source_file") {
                    break;
                }
                cur = ctx.parent_of(p);
            }
            let raw = ctx.text(node).trim();
            for seg in raw.split("::") {
                emit_rust_type_ref(seg, line, ctx);
            }
        }
        "type_identifier" => {
            // Skip the defining name of `struct Foo` / `enum Foo` / `trait Foo` / `type Foo`
            // and the `impl Foo` header target (methods inside `impl Foo` already link to `Foo`).
            if let Some(parent) = ctx.parent_of(node) {
                if matches!(
                    ctx.kind_of(parent),
                    "struct_item" | "enum_item" | "trait_item" | "type_item"
                ) && parent
                    .child_by_field_id(ctx.ids.f_name)
                    .map(|n| n.id() == node.id())
                    .unwrap_or(false)
                {
                    return;
                }
                if ctx.kind_of(parent) == "impl_item"
                    && parent
                        .child_by_field_id(ctx.ids.f_type)
                        .map(|n| n.id() == node.id())
                        .unwrap_or(false)
                {
                    return;
                }
                if ctx.kind_of(parent) == "type_parameter" {
                    return;
                }
            }
            emit_rust_type_ref(ctx.text(node).trim(), line, ctx);
        }
        _ => {}
    }
}

/// Extract TypeScript/TSX/JS type, interface, and class references
/// (`foo: AuthConfig`, `new AuthService()`) as `@type` references.
fn extract_ts_type_ref<'a, 't>(node: Node<'t>, kind: &str, ctx: &mut ExtractCtx<'a, 't>) {
    let line = node.start_position().row + 1;
    match kind {
        "type_identifier" => {
            if let Some(parent) = ctx.parent_of(node) {
                if matches!(
                    ctx.kind_of(parent),
                    "interface_declaration"
                        | "type_alias_declaration"
                        | "class_declaration"
                        | "abstract_class_declaration"
                        | "enum_declaration"
                        | "type_parameter"
                ) && parent
                    .child_by_field_id(ctx.ids.f_name)
                    .map(|n| n.id() == node.id())
                    .unwrap_or(false)
                {
                    return;
                }
            }
            emit_rust_type_ref(ctx.text(node).trim(), line, ctx);
        }
        "new_expression" => {
            if let Some(ctor) = node.child_by_field_id(ctx.ids.f_constructor) {
                let raw = ctx.text(ctor).trim();
                let leaf = raw.rsplit('.').next().unwrap_or(raw).trim();
                if matches!(
                    ctx.language,
                    Language::JavaScript | Language::TypeScript | Language::Tsx
                ) && is_ident(leaf)
                {
                    // `new Foo()` is a constructor call (a `calls` edge to the class, or to an ES5
                    // constructor function in JS), the same in JS, TS and TSX.
                    // `new Stats.Panel()`: `@new:Stats`.
                    let on = raw.rsplit_once('.').map(|(on, _)| on.trim()).filter(|on| on.split('.').all(is_ident));
                    let on = on.filter(|on| !matches!(on.split('.').next(), Some("this" | "exports" | "module")));
                    ctx.calls.push(ParsedCall {
                        caller_qualified_name: ctx.current_caller(),
                        receiver: Some(on.map_or("@new".to_string(), |on| format!("@new:{on}"))),
                        callee_name: leaf.to_string(),
                        line,
                        arg_count: None,
                        labels: None,
                    });
                } else if ctx.language != Language::JavaScript {
                    emit_rust_type_ref(leaf, line, ctx);
                }
            }
        }
        _ => {}
    }
}

/// Extract React JSX component invocations (`<FnComp />`, `<ArrowComp></ArrowComp>`,
/// `<MemoComp />`, `<Menu.Item />`) as real calls so function components, arrow components,
/// wrapped `memo`/`forwardRef` components, class components, and compound member components
/// all link uniformly through the call resolver.
fn extract_ts_jsx_call(node: Node, ctx: &mut ExtractCtx) {
    let Some(name_node) = node.child_by_field_id(ctx.ids.f_name) else {
        return;
    };
    let raw = ctx.text(name_node).trim();
    if raw.is_empty() {
        return;
    }
    let line = name_node.start_position().row + 1;
    if let Some((lhs, rhs)) = raw.rsplit_once('.') {
        let prop = rhs.trim();
        let recv = if lhs.trim() == "this" {
            "this".to_string()
        } else {
            clean_receiver(lhs)
        };
        if !recv.is_empty() && is_ident(prop) {
            ctx.calls.push(ParsedCall {
                caller_qualified_name: ctx.current_caller(),
                receiver: Some(recv),
                callee_name: prop.to_string(),
                line,
                arg_count: None,
                labels: None,
            });
        }
    } else {
        // Lowercase single-identifier JSX tags (`div`, `span`, `button`, `svg`, ...) are HTML/SVG
        // intrinsic elements in React, never JS/TS component references.
        let starts_lower = raw
            .chars()
            .next()
            .map(|c| c.is_ascii_lowercase())
            .unwrap_or(false);
        if !starts_lower && is_ident(raw) {
            ctx.calls.push(ParsedCall {
                caller_qualified_name: ctx.current_caller(),
                receiver: None,
                callee_name: raw.to_string(),
                line,
                arg_count: None,
                labels: None,
            });
        }
    }
}

/// Extract TypeScript/JS getter reads (`moduleRef.middlewares`, `this.value`, `holder?.value`)
/// as `@prop:<receiver>` and setter writes (`holder.value = 5`, `this.value = 5`) as `@prop_set:<receiver>`.
fn extract_ts_property_read<'a, 't>(node: Node<'t>, ctx: &mut ExtractCtx<'a, 't>) {
    let mut is_lhs_write = false;
    if let Some(parent) = ctx.parent_of(node) {
        let pk = ctx.kind_of(parent);
        // Skip `obj.method(...)` — already captured by `extract_call`
        if pk == "call_expression"
            && parent
                .child_by_field_id(ctx.ids.f_function)
                .map(|n| n.id() == node.id())
                .unwrap_or(false)
        {
            return;
        }
        // Skip `new ns.Cls()` — captured by `extract_ts_type_ref`
        if pk == "new_expression"
            && parent
                .child_by_field_id(ctx.ids.f_constructor)
                .map(|n| n.id() == node.id())
                .unwrap_or(false)
        {
            return;
        }
        if matches!(pk, "assignment_expression" | "augmented_assignment_expression")
            && parent
                .child_by_field_id(ctx.ids.f_left)
                .map(|n| n.id() == node.id())
                .unwrap_or(false)
        {
            is_lhs_write = true;
        }
        if matches!(pk, "import_statement" | "export_statement" | "decorator") {
            return;
        }
    }
    let Some(obj_node) = node.child_by_field_id(ctx.ids.f_object) else {
        return;
    };
    let Some(prop_node) = node.child_by_field_id(ctx.ids.f_property) else {
        return;
    };
    let attr = ctx.text(prop_node).trim();
    if attr.len() < 2 || !is_ident(attr) || is_noise_call(ctx.language, attr) {
        return;
    }
    // Skip UpperCamelCase class/namespace accesses (`ns.MyClass`) and ALL_CAPS constants
    if attr
        .chars()
        .next()
        .map(|c| c.is_ascii_uppercase())
        .unwrap_or(false)
    {
        return;
    }
    let obj_raw = ctx.text(obj_node).trim();
    let obj = if obj_raw == "this" || obj_raw == "super" {
        obj_raw.to_string()
    } else {
        clean_receiver(obj_raw)
    };
    if obj.is_empty() {
        return;
    }
    let prefix = if is_lhs_write { "@prop_set:" } else { "@prop:" };
    ctx.calls.push(ParsedCall {
        caller_qualified_name: ctx.current_caller(),
        receiver: Some(format!("{}{}", prefix, obj)),
        callee_name: attr.to_string(),
        line: node.start_position().row + 1,
        arg_count: None,
        labels: None,
    });
}

/// Capture destructured getter reads (`const { middlewares, injectables } = moduleRef`).
fn extract_ts_destructured_property_reads(node: Node, ctx: &mut ExtractCtx) {
    let Some(name_node) = node.child_by_field_id(ctx.ids.f_name) else {
        return;
    };
    if ctx.kind_of(name_node) != "object_pattern" {
        return;
    }
    let Some(val_node) = node.child_by_field_id(ctx.ids.f_value) else {
        return;
    };
    let obj_raw = ctx.text(val_node).trim();
    let obj = if obj_raw == "this" {
        "this".to_string()
    } else {
        clean_receiver(obj_raw)
    };
    if obj.is_empty() {
        return;
    }
    let mut cursor = name_node.walk();
    for ch in name_node.named_children(&mut cursor) {
        let prop_name = match ctx.kind_of(ch) {
            "shorthand_property_identifier_pattern" => Some(ctx.text(ch).trim()),
            "pair_pattern" => ch.child_by_field_id(ctx.ids.f_key).map(|k| ctx.text(k).trim()),
            "object_assignment_pattern" => ch
                .child_by_field_id(ctx.ids.f_left)
                .filter(|l| ctx.kind_of(l) == "shorthand_property_identifier_pattern")
                .map(|l| ctx.text(l).trim()),
            _ => None,
        };
        if let Some(attr) = prop_name {
            if attr.len() >= 2
                && is_ident(attr)
                && !is_noise_call(ctx.language, attr)
                && !attr
                    .chars()
                    .next()
                    .map(|c| c.is_ascii_uppercase())
                    .unwrap_or(false)
            {
                ctx.calls.push(ParsedCall {
                    caller_qualified_name: ctx.current_caller(),
                    receiver: Some(format!("@prop:{}", obj)),
                    callee_name: attr.to_string(),
                    line: ch.start_position().row + 1,
                    arg_count: None,
                    labels: None,
                });
            }
        }
    }
}

fn emit_ts_value_expr(expr: Node, ctx: &mut ExtractCtx, depth: u8) {
    if depth > 4 {
        return;
    }
    let line = expr.start_position().row + 1;
    match ctx.kind_of(expr) {
        "identifier" => {
            let name = ctx.text(expr).trim();
            if name.len() >= 2
                && is_ident(name)
                && !matches!(
                    name,
                    "true"
                        | "false"
                        | "null"
                        | "undefined"
                        | "this"
                        | "super"
                        | "arguments"
                        | "NaN"
                        | "Infinity"
                        | "Object"
                        | "Array"
                        | "String"
                        | "Number"
                        | "Boolean"
                        | "Promise"
                        | "Error"
                        | "Map"
                        | "Set"
                        | "Date"
                        | "RegExp"
                        | "Symbol"
                        | "Function"
                        | "console"
                        | "window"
                        | "document"
                        | "global"
                        | "globalThis"
                        | "process"
                        | "Buffer"
                        | "Math"
                        | "JSON"
                        | "Reflect"
                        | "Proxy"
                )
            {
                ctx.calls.push(ParsedCall {
                    caller_qualified_name: ctx.current_caller(),
                    receiver: Some("@val".to_string()),
                    callee_name: name.to_string(),
                    line,
                    arg_count: None,
                    labels: None,
                });
            }
        }
        "member_expression" => {
            if let (Some(obj_node), Some(prop_node)) = (
                expr.child_by_field_id(ctx.ids.f_object),
                expr.child_by_field_id(ctx.ids.f_property),
            ) {
                let prop = ctx.text(prop_node).trim();
                let obj_raw = ctx.text(obj_node).trim();
                let obj = if obj_raw == "this" {
                    "this".to_string()
                } else {
                    clean_receiver(obj_raw)
                };
                if prop.len() >= 2 && is_ident(prop) && !obj.is_empty() && !is_noise_call(ctx.language, prop) {
                    ctx.calls.push(ParsedCall {
                        caller_qualified_name: ctx.current_caller(),
                        receiver: Some(format!("@val:{}", obj)),
                        callee_name: prop.to_string(),
                        line,
                        arg_count: None,
                        labels: None,
                    });
                }
            }
        }
        // `make<App>` is the function with its type.
        "parenthesized_expression"
        | "as_expression"
        | "satisfies_expression"
        | "instantiation_expression"
        | "non_null_expression" => {
            if let Some(inner) = expr.named_child(0) {
                emit_ts_value_expr(inner, ctx, depth + 1);
            }
        }
        "binary_expression" => {
            let op = expr
                .child_by_field_id(ctx.ids.f_operator)
                .map(|o| ctx.text(o).trim())
                .unwrap_or("");
            if matches!(op, "||" | "??" | "&&") {
                if let Some(l) = expr.child_by_field_id(ctx.ids.f_left) {
                    emit_ts_value_expr(l, ctx, depth + 1);
                }
                if let Some(r) = expr.child_by_field_id(ctx.ids.f_right) {
                    emit_ts_value_expr(r, ctx, depth + 1);
                }
            }
        }
        "ternary_expression" => {
            if let Some(c) = expr.child_by_field_id(ctx.ids.f_consequence) {
                emit_ts_value_expr(c, ctx, depth + 1);
            }
            if let Some(a) = expr.child_by_field_id(ctx.ids.f_alternative) {
                emit_ts_value_expr(a, ctx, depth + 1);
            }
        }
        "call_expression" => {
            // Capture `this.onClick.bind(this)` / `handler.bind(null)` passed as a callback value
            if let Some(func) = expr.child_by_field_id(ctx.ids.f_function) {
                if ctx.kind_of(func) == "member_expression" {
                    if let (Some(obj), Some(prop)) = (
                        func.child_by_field_id(ctx.ids.f_object),
                        func.child_by_field_id(ctx.ids.f_property),
                    ) {
                        if ctx.text(prop).trim() == "bind" {
                            emit_ts_value_expr(obj, ctx, depth + 1);
                        }
                    }
                }
            }
        }
        _ => {}
    }
}

/// Extract TypeScript/JS functions/classes/methods passed by value as callbacks, JSX props,
/// object properties, array entries, bare decorators, or RHS value expressions
/// (e.g. `setTimeout(useLater, 10)`, `onClick={handleSave}`, `onContextMenu={this.handleMenu}`,
/// `const x = React.useSyncExternalStore || polyfill`, `{ value: drainBuffer }`, `@Sealed`)
/// using strict `@val` / `@val:<recv>` tags resolved ONLY against lexical imports & same-file symbols.
fn extract_ts_value_ref<'a, 't>(
    node: Node<'t>,
    kind: &str,
    ctx: &mut ExtractCtx<'a, 't>,
    cursor: &mut tree_sitter::TreeCursor<'t>,
) {
    match kind {
        "new_expression" => {
            if let Some(args) = node.child_by_field_id(ctx.ids.f_arguments) {
                for ch in args.named_children(cursor) {
                    emit_ts_value_expr(ch, ctx, 0);
                }
            }
        }
        "call_expression" => {
            if let Some(args) = node.child_by_field_id(ctx.ids.f_arguments) {
                for ch in args.named_children(cursor) {
                    emit_ts_value_expr(ch, ctx, 0);
                }
            }
            // `(useExplicit ? createExplicitOptimizer : createOptimizer)(env)`: the chosen function is
            // called, so each branch is a reference.
            if let Some(f) = node.child_by_field_id(ctx.ids.f_function) {
                if ctx.kind_of(f) == "parenthesized_expression"
                    && f.named_child(0)
                        .is_some_and(|i| matches!(ctx.kind_of(i), "ternary_expression" | "binary_expression"))
                {
                    emit_ts_value_expr(f, ctx, 0);
                }
                // `setUp.call(this, 1)`
                let is_call = |name: Node| matches!(ctx.text(name), "call" | "apply");
                if ctx.kind_of(f) == "member_expression" && f.child_by_field_id(ctx.ids.f_property).is_some_and(is_call) {
                    if let Some(called) = f.child_by_field_id(ctx.ids.f_object) {
                        emit_ts_value_expr(called, ctx, 0);
                    }
                }
            }
        }
        // `any: () => callback`, and not `(x) => x`
        "arrow_function" => {
            let Some(body) = node.child_by_field_id(ctx.ids.f_body).filter(|body| ctx.kind_of(*body) == "identifier") else { return };
            let mut given = ctx.source[node.start_byte()..body.start_byte()].split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '$')));
            let name = ctx.text(body);
            if !given.any(|word| word == name) {
                emit_ts_value_expr(body, ctx, 0);
            }
        }
        "pair" => {
            if let Some(val) = node.child_by_field_id(ctx.ids.f_value) {
                if node.child_by_field_id(ctx.ids.f_key).is_some_and(|key| ctx.text(key) == ctx.text(val)) {
                    ctx.js_members.insert(ctx.text(val));
                }
                emit_ts_value_expr(val, ctx, 0);
            }
        }
        "object" => {
            for ch in node.named_children(cursor) {
                if ctx.kind_of(ch) == "shorthand_property_identifier" {
                    let name = ctx.text(ch).trim();
                    ctx.js_members.insert(name);
                    if name.len() >= 2 && is_ident(name) {
                        ctx.calls.push(ParsedCall {
                            caller_qualified_name: ctx.current_caller(),
                            receiver: Some("@val".to_string()),
                            callee_name: name.to_string(),
                            line: ch.start_position().row + 1,
                            arg_count: None,
                            labels: None,
                        });
                    }
                }
            }
        }
        "array" => {
            for ch in node.named_children(cursor) {
                emit_ts_value_expr(ch, ctx, 0);
            }
        }
        "decorator" => {
            // Bare decorator without parens: `@Sealed class Foo {}` (parenthesized `@Injectable()`
            // is already captured by `extract_call` via its `call_expression` child).
            if let Some(expr) = node.named_child(0) {
                if ctx.kind_of(expr) != "call_expression" {
                    emit_ts_value_expr(expr, ctx, 0);
                }
            }
        }
        "jsx_attribute" => {
            // JSX prop expressions: `onClick={handleSave}`, `onPointerDown={this.onPointerDown}`,
            // `onContextMenu={this.handleCanvasContextMenu.bind(this)}`
            for ch in node.named_children(cursor) {
                if ctx.kind_of(ch) == "jsx_expression" {
                    if let Some(inner) = ch.named_child(0) {
                        emit_ts_value_expr(inner, ctx, 0);
                    }
                }
            }
        }
        "variable_declarator" | "public_field_definition" | "field_definition" => {
            if let Some(val) = node.child_by_field_id(ctx.ids.f_value) {
                if !matches!(ctx.kind_of(val), "arrow_function" | "function_expression") {
                    emit_ts_value_expr(val, ctx, 0);
                }
            }
        }
        "assignment_expression" => {
            if let Some(rhs) = node.child_by_field_id(ctx.ids.f_right) {
                let member = node.child_by_field_id(ctx.ids.f_left).and_then(|to| to.child_by_field_id(ctx.ids.f_property));
                if member.is_some_and(|member| ctx.text(member) == ctx.text(rhs)) {
                    ctx.js_members.insert(ctx.text(rhs));
                }
                if !matches!(ctx.kind_of(rhs), "arrow_function" | "function_expression") {
                    emit_ts_value_expr(rhs, ctx, 0);
                }
            }
        }
        "return_statement" => {
            if let Some(expr) = node.named_child(0) {
                if !matches!(ctx.kind_of(expr), "arrow_function" | "function_expression") {
                    emit_ts_value_expr(expr, ctx, 0);
                }
            }
        }
        _ => {}
    }
}

/// Extract Python type annotations (`x: UserModel -> ResultModel`), `except CustomError:`,
/// and `raise CustomError(...)` references as `@type` references.
fn emit_py_value_expr(expr: Node, ctx: &mut ExtractCtx, depth: u8) {
    if depth > 4 {
        return;
    }
    let line = expr.start_position().row + 1;
    match ctx.kind_of(expr) {
        "identifier" => {
            let name = ctx.text(expr).trim();
            if name.len() >= 2
                && is_ident(name)
                && !matches!(
                    name,
                    "True"
                        | "False"
                        | "None"
                        | "self"
                        | "cls"
                        | "super"
                        | "int"
                        | "str"
                        | "float"
                        | "bool"
                        | "bytes"
                        | "list"
                        | "dict"
                        | "set"
                        | "tuple"
                        | "object"
                        | "type"
                        | "Exception"
                        | "BaseException"
                        | "ValueError"
                        | "TypeError"
                        | "KeyError"
                        | "RuntimeError"
                        | "NotImplementedError"
                        | "len"
                        | "range"
                        | "print"
                        | "open"
                        | "id"
                        | "any"
                        | "all"
                        | "min"
                        | "max"
                        | "sum"
                        | "zip"
                        | "map"
                        | "filter"
                        | "sorted"
                        | "enumerate"
                        | "isinstance"
                        | "issubclass"
                        | "getattr"
                        | "setattr"
                        | "hasattr"
                        | "callable"
                        | "property"
                        | "staticmethod"
                        | "classmethod"
                )
            {
                ctx.calls.push(ParsedCall {
                    caller_qualified_name: ctx.current_caller(),
                    receiver: Some("@val".to_string()),
                    callee_name: name.to_string(),
                    line,
                    arg_count: None,
                    labels: None,
                });
            }
        }
        "attribute" => {
            if let (Some(obj_node), Some(attr_node)) = (
                expr.child_by_field_id(ctx.ids.f_object),
                expr.child_by_field_id(ctx.ids.f_attribute),
            ) {
                let attr = ctx.text(attr_node).trim();
                let obj_raw = ctx.text(obj_node).trim();
                let obj = if obj_raw == "self" || obj_raw == "cls" {
                    obj_raw.to_string()
                } else {
                    clean_receiver(obj_raw)
                };
                if attr.len() >= 2 && is_ident(attr) && !obj.is_empty() && !is_noise_call(ctx.language, attr) {
                    ctx.calls.push(ParsedCall {
                        caller_qualified_name: ctx.current_caller(),
                        receiver: Some(format!("@val:{}", obj)),
                        callee_name: attr.to_string(),
                        line,
                        arg_count: None,
                        labels: None,
                    });
                }
            }
        }
        "parenthesized_expression" => {
            if let Some(inner) = expr.named_child(0) {
                emit_py_value_expr(inner, ctx, depth + 1);
            }
        }
        "boolean_operator" => {
            if let Some(l) = expr.child_by_field_id(ctx.ids.f_left) {
                emit_py_value_expr(l, ctx, depth + 1);
            }
            if let Some(r) = expr.child_by_field_id(ctx.ids.f_right) {
                emit_py_value_expr(r, ctx, depth + 1);
            }
        }
        "conditional_expression" => {
            if let Some(c) = expr.named_child(0) {
                emit_py_value_expr(c, ctx, depth + 1);
            }
            if let Some(a) = expr.named_child(2) {
                emit_py_value_expr(a, ctx, depth + 1);
            }
        }
        _ => {}
    }
}

/// Extract Python functions/methods/classes passed by value as call arguments, keyword values,
/// returns, assignments, or collection entries (e.g. `asyncio.to_thread(generate_pdf_response, ...)`,
/// `tasks.add_task(fn)`, `Depends(get_db)`, `HANDLERS = [fn]`, `return fn`) using strict `@val` /
/// `@val:<recv>` tags resolved ONLY against lexical imports & same-file symbols.
fn extract_py_value_ref<'a, 't>(
    node: Node<'t>,
    kind: &str,
    ctx: &mut ExtractCtx<'a, 't>,
    cursor: &mut tree_sitter::TreeCursor<'t>,
) {
    match kind {
        "call" => {
            if let Some(args) = node.child_by_field_id(ctx.ids.f_arguments) {
                for ch in args.named_children(cursor) {
                    match ctx.kind_of(ch) {
                        "keyword_argument" => {
                            if let Some(val) = ch.child_by_field_id(ctx.ids.f_value) {
                                emit_py_value_expr(val, ctx, 0);
                            }
                        }
                        "list_splat" | "dictionary_splat" => {
                            if let Some(inner) = ch.named_child(0) {
                                emit_py_value_expr(inner, ctx, 0);
                            }
                        }
                        _ => emit_py_value_expr(ch, ctx, 0),
                    }
                }
            }
        }
        "return_statement" => {
            for ch in node.named_children(cursor) {
                emit_py_value_expr(ch, ctx, 0);
            }
        }
        "assignment" => {
            if let Some(rhs) = node.child_by_field_id(ctx.ids.f_right) {
                emit_py_value_expr(rhs, ctx, 0);
            }
        }
        "pair" => {
            if let Some(val) = node.child_by_field_id(ctx.ids.f_value) {
                emit_py_value_expr(val, ctx, 0);
            }
        }
        "list" | "tuple" | "set" => {
            for ch in node.named_children(cursor) {
                emit_py_value_expr(ch, ctx, 0);
            }
        }
        "default_parameter" | "typed_default_parameter" => {
            if let Some(val) = node.child_by_field_id(ctx.ids.f_value) {
                emit_py_value_expr(val, ctx, 0);
            }
        }
        "comparison_operator" => {
            // Capture identity/equality checks against function values (`assert svc._now is naive_utc_now`)
            let txt = ctx.text(node);
            if txt.contains(" is ") || txt.contains(" == ") || txt.contains(" != ") {
                for ch in node.named_children(cursor) {
                    emit_py_value_expr(ch, ctx, 0);
                }
            }
        }
        _ => {}
    }
}

/// Python: a function in a function that other code gets, returned (`return check`) or in an object
/// under its own name (`form.save_m2m = save_m2m`, `Scorer(rank=rank)`).
fn note_py_handed_out(node: Node, kind: &str, ctx: &mut ExtractCtx) {
    let mut names = Vec::new();
    match kind {
        "return_statement" | "yield" => {
            if let Some(value) = node.named_child(0) {
                py_values_in(value, ctx, &mut names);
            }
        }
        "assignment" => {
            let left = node.child_by_field_id(ctx.ids.f_left).filter(|left| ctx.kind_of(*left) == "attribute");
            let value = node.child_by_field_id(ctx.ids.f_right).map_or("", |right| ctx.text(right));
            if left.is_some_and(|left| ctx.text(left).rsplit('.').next() == Some(value)) {
                names.push(value);
            }
        }
        "call" => {
            let callee = node.child_by_field_id(ctx.ids.f_function).map_or("", |callee| ctx.text(callee));
            let builds = callee.rsplit('.').next().is_some_and(|name| name.starts_with(|c: char| c.is_uppercase()));
            let Some(args) = node.child_by_field_id(ctx.ids.f_arguments).filter(|_| builds || callee == "setattr") else { return };
            let text = |part: Option<Node>| part.map_or("", |part| ctx.text(part));
            if callee == "setattr" {
                let value = text(args.named_child(2));
                names.extend((text(args.named_child(1)).trim_matches(['"', '\'']) == value).then_some(value));
            }
            let mut cursor = args.walk();
            let named = args.named_children(&mut cursor).filter(|arg| builds && ctx.kind_of(*arg) == "keyword_argument");
            names.extend(named.filter_map(|arg| {
                let value = text(arg.child_by_field_id(ctx.ids.f_value));
                (text(arg.child_by_field_id(ctx.ids.f_name)) == value).then_some(value)
            }));
        }
        _ => {}
    }
    names.retain(|name| ctx.py_inner.contains(*name));
    if !names.is_empty() {
        let owner = ctx.current_caller();
        ctx.returned_idents.extend(names.into_iter().map(|name| (owner.clone(), name.to_string())));
    }
}

/// The names in a Python expression whose values are part of what it gives.
fn py_values_in<'a>(node: Node, ctx: &ExtractCtx<'a, '_>, out: &mut Vec<&'a str>) {
    match ctx.kind_of(node) {
        "identifier" => out.push(ctx.text(node)),
        "attribute" | "subscript" | "lambda" | "comparison_operator" | "string" | "yield" => {}
        "keyword_argument" => {
            if let Some(value) = node.child_by_field_id(ctx.ids.f_value) {
                py_values_in(value, ctx, out);
            }
        }
        // `return functools.wraps(view)(inner)`
        "call" => {
            if let Some(args) = node.child_by_field_id(ctx.ids.f_arguments) {
                py_values_in(args, ctx, out);
            }
        }
        _ => {
            for part in node.named_children(&mut node.walk()) {
                py_values_in(part, ctx, out);
            }
        }
    }
}

fn extract_py_type_ref<'a, 't>(node: Node<'t>, kind: &str, ctx: &mut ExtractCtx<'a, 't>) {
    let line = node.start_position().row + 1;
    match kind {
        "type" => {
            let txt = ctx.text(node);
            for tok in txt.split(|c: char| !c.is_alphanumeric() && c != '_') {
                emit_rust_type_ref(tok, line, ctx);
            }
        }
        "except_clause" => {
            let txt = ctx.text(node);
            let head = txt.split(':').next().unwrap_or(txt);
            for tok in head.split(|c: char| !c.is_alphanumeric() && c != '_') {
                emit_rust_type_ref(tok, line, ctx);
            }
        }
        "raise_statement" => {
            let txt = ctx.text(node);
            let first = txt
                .trim_start_lit("raise")
                .trim()
                .split(['(', ' '])
                .next()
                .unwrap_or("");
            let leaf = first.rsplit('.').next().unwrap_or(first).trim();
            emit_rust_type_ref(leaf, line, ctx);
        }
        _ => {}
    }
}

/// Extract PEP 562 lazy export lookup tables (`_dynamic_imports = {'BaseModel': (__spec__.parent, '.main')}`,
/// `_LAZY = {'make': '.impl'}`, `{'Public': ('.impl', 'Orig')}`) as `@type_only:` barrel re-exports
/// so `from pkg import X`, `pkg.X(...)`, and `class Y(pkg.Base)` resolve cleanly without creating `cycles`.
fn extract_py_dynamic_imports(node: Node, ctx: &mut ExtractCtx) {
    let in_top_or_getattr = ctx.active_fn_stack.is_empty()
        || ctx
            .active_fn_stack
            .last()
            .map(|f| f == "__getattr__")
            .unwrap_or(false);
    if !in_top_or_getattr {
        return;
    }
    let Some(lhs) = node.child_by_field_id(ctx.ids.f_left) else {
        return;
    };
    let Some(rhs) = node.child_by_field_id(ctx.ids.f_right) else {
        return;
    };
    if ctx.kind_of(rhs) != "dictionary" {
        return;
    }
    let lhs_l = ctx.text(lhs).trim().to_ascii_lowercase();
    let looks_like_import_table = lhs_l.contains("import")
        || lhs_l.contains("export")
        || lhs_l.contains("lazy")
        || lhs_l.contains("dynamic")
        || lhs_l.contains("attr")
        || ctx.source.contains("def __getattr__");
    if !looks_like_import_table {
        return;
    }
    let unquote = |raw: &str| -> Option<String> {
        let t = raw.trim();
        let body = t
            .strip_prefix("'''")
            .and_then(|s| s.strip_suffix("'''"))
            .or_else(|| t.strip_prefix("\"\"\"").and_then(|s| s.strip_suffix("\"\"\"")))
            .or_else(|| t.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
            .or_else(|| t.strip_prefix('"').and_then(|s| s.strip_suffix('"')))?;
        Some(body.to_string())
    };
    let looks_like_mod = |s: &str| -> bool {
        !s.is_empty()
            && !s.contains(char::is_whitespace)
            && !s.contains('/')
            && !s.contains('\\')
            && (s.starts_with('.')
                || s.contains('.')
                || (ctx.source.contains("def __getattr__") && is_ident(s)))
    };

    let mut cursor = rhs.walk();
    for pair in rhs.named_children(&mut cursor) {
        if ctx.kind_of(pair) != "pair" {
            continue;
        }
        let Some(k_node) = pair.child_by_field_id(ctx.ids.f_key) else {
            continue;
        };
        let Some(v_node) = pair.child_by_field_id(ctx.ids.f_value) else {
            continue;
        };
        if ctx.kind_of(k_node) != "string" {
            continue;
        }
        let Some(sym_name) = unquote(ctx.text(k_node)) else {
            continue;
        };
        if !is_ident(&sym_name) {
            continue;
        }
        let line = pair.start_position().row + 1;
        let mut parsed: Option<(String, String)> = None;
        if ctx.kind_of(v_node) == "string" {
            if let Some(m) = unquote(ctx.text(v_node)) {
                if looks_like_mod(&m) {
                    parsed = Some((m, sym_name.clone()));
                }
            }
        } else if ctx.kind_of(v_node) == "tuple" {
            let mut tc = v_node.walk();
            let elems: Vec<Node> = v_node.named_children(&mut tc).collect();
            if elems.len() == 2 {
                let s0 = if elems[0].kind() == "string" {
                    unquote(ctx.text(elems[0]))
                } else {
                    None
                };
                let s1 = if elems[1].kind() == "string" {
                    unquote(ctx.text(elems[1]))
                } else {
                    None
                };
                match (s0, s1) {
                    (Some(a), Some(b)) => {
                        if looks_like_mod(&a) && is_ident(&b) {
                            parsed = Some((a, b));
                        } else if looks_like_mod(&b) && is_ident(&a) {
                            parsed = Some((b, a));
                        }
                    }
                    (None, Some(b)) if looks_like_mod(&b) => {
                        // Pydantic style: `'BaseModel': (__spec__.parent, '.main')`
                        parsed = Some((b, sym_name.clone()));
                    }
                    (Some(a), None) if looks_like_mod(&a) => {
                        parsed = Some((a, sym_name.clone()));
                    }
                    _ => {}
                }
            }
        }
        if let Some((mod_path, orig_name)) = parsed {
            ctx.imports.push(ParsedImport {
                raw_module: format!("@type_only:{}", mod_path),
                imported_name: Some(format!("__reexport__:{}", orig_name)),
                alias: Some(sym_name),
                line,
            });
        }
    }
}

/// Extract bare Python decorators (`@plain`, `@deco.wrapper`) as calls; `@with_args("x")`
/// is already captured by `extract_call` because its child is a `call` node.
fn extract_py_decorator_call(node: Node, ctx: &mut ExtractCtx) {
    let Some(expr) = node.named_child(0) else {
        return;
    };
    let line = node.start_position().row + 1;
    let is_builtin_decorator = |name: &str| {
        matches!(
            name,
            "property"
                | "staticmethod"
                | "classmethod"
                | "overload"
                | "abstractmethod"
                | "cached_property"
                | "dataclass"
                | "final"
                | "override"
                | "setter"
                | "deleter"
                | "getter"
                | "lru_cache"
                | "cache"
                | "contextmanager"
                | "asynccontextmanager"
                | "wraps"
                | "singledispatch"
                | "total_ordering"
        )
    };
    match ctx.kind_of(expr) {
        "identifier" => {
            let name = ctx.text(expr).trim();
            if is_ident(name) && !is_builtin_decorator(name) {
                ctx.calls.push(ParsedCall {
                    caller_qualified_name: ctx.current_caller(),
                    receiver: None,
                    callee_name: name.to_string(),
                    line,
                    arg_count: None,
                    labels: None,
                });
            }
        }
        "attribute" => {
            let Some(obj_node) = expr.child_by_field_id(ctx.ids.f_object) else {
                return;
            };
            let Some(attr_node) = expr.child_by_field_id(ctx.ids.f_attribute) else {
                return;
            };
            let attr = ctx.text(attr_node).trim();
            let obj = clean_receiver(ctx.text(obj_node));
            if is_ident(attr) && !obj.is_empty() && !is_builtin_decorator(attr) {
                ctx.calls.push(ParsedCall {
                    caller_qualified_name: ctx.current_caller(),
                    receiver: Some(obj),
                    callee_name: attr.to_string(),
                    line,
                    arg_count: None,
                    labels: None,
                });
            }
        }
        _ => {}
    }
}

/// Extract Python `@property` attribute reads (`client.is_closed`, `response.text`, `self.base_url`)
/// as `@prop:<receiver>` and LHS attribute writes (`self.base_url = ...`, `self.is_closed = False`)
/// as `@prop_set:<receiver>` so resolver.rs can link getters/setters AND distinguish plain attributes
/// (`Response.is_closed`) from `@property` getters (`BaseClient.is_closed`).
fn extract_py_property_read<'a, 't>(node: Node<'t>, ctx: &mut ExtractCtx<'a, 't>) {
    let mut is_lhs_write = false;
    if let Some(parent) = ctx.parent_of(node) {
        let pk = ctx.kind_of(parent);
        // Skip `obj.method(...)` — already captured by `extract_call`
        if pk == "call"
            && parent
                .child_by_field_id(ctx.ids.f_function)
                .map(|n| n.id() == node.id())
                .unwrap_or(false)
        {
            return;
        }
        // Tag LHS attribute writes (`self._closed = True`, `self.base_url = url`) as `@prop_set:`
        if matches!(pk, "assignment" | "augmented_assignment")
            && parent
                .child_by_field_id(ctx.ids.f_left)
                .map(|n| n.id() == node.id())
                .unwrap_or(false)
        {
            is_lhs_write = true;
        }
        if matches!(
            pk,
            "import_statement"
                | "import_from_statement"
                | "dotted_name"
                | "aliased_import"
                | "decorator"
                | "type"
        ) {
            return;
        }
        // Skip module-path prefixes before a class/type access (`urllib.request.Request`,
        // `http.cookiejar.Cookie`) and anything inside a `class Foo(urllib.request.Request):` base list.
        if pk == "attribute" {
            if let Some(p_attr) = parent.child_by_field_id(ctx.ids.f_attribute) {
                if ctx
                    .text(p_attr)
                    .trim()
                    .chars()
                    .next()
                    .map(|c| c.is_ascii_uppercase())
                    .unwrap_or(false)
                {
                    return;
                }
            }
        }
        let mut anc = Some(parent);
        while let Some(a) = anc {
            if ctx.kind_of(a) == "attribute" {
                anc = ctx.parent_of(a);
                continue;
            }
            if ctx.kind_of(a) == "argument_list"
                && ctx
                    .parent_of(a)
                    .map(|gp| ctx.kind_of(gp) == "class_definition")
                    .unwrap_or(false)
            {
                return;
            }
            break;
        }
    }
    let Some(obj_node) = node.child_by_field_id(ctx.ids.f_object) else {
        return;
    };
    let Some(attr_node) = node.child_by_field_id(ctx.ids.f_attribute) else {
        return;
    };
    let attr = ctx.text(attr_node).trim();
    if attr.len() < 2 || !is_ident(attr) || attr.starts_with("__") || is_noise_call(ctx.language, attr) {
        return;
    }
    // Skip ALL_CAPS constants and UpperCamelCase class accesses (`httpx.Client`)
    if attr
        .chars()
        .next()
        .map(|c| c.is_ascii_uppercase())
        .unwrap_or(false)
    {
        return;
    }
    let obj_raw = ctx.text(obj_node).trim();
    let obj = if obj_raw == "self" || obj_raw == "cls" {
        obj_raw.to_string()
    } else {
        clean_receiver(obj_raw)
    };
    if obj.is_empty() {
        return;
    }
    let prefix = if is_lhs_write { "@prop_set:" } else { "@prop:" };
    ctx.calls.push(ParsedCall {
        caller_qualified_name: ctx.current_caller(),
        receiver: Some(format!("{}{}", prefix, obj)),
        callee_name: attr.to_string(),
        line: node.start_position().row + 1,
        arg_count: None,
        labels: None,
    });
}

/// Extract Go struct/interface type references (`cfg Config`, `Server{...}`) as `@type` references.
fn extract_go_type_ref<'a, 't>(node: Node<'t>, kind: &str, ctx: &mut ExtractCtx<'a, 't>) {
    let line = node.start_position().row + 1;
    match kind {
        "type_identifier" => {
            if let Some(parent) = ctx.parent_of(node) {
                if matches!(ctx.kind_of(parent), "type_spec" | "type_alias")
                    && parent
                        .child_by_field_id(ctx.ids.f_name)
                        .map(|n| n.id() == node.id())
                        .unwrap_or(false)
                {
                    return;
                }
            }
            let of = ctx.parent_of(node).filter(|of| ctx.kind_of(*of) == "qualified_type");
            let package = of.and_then(|of| of.child_by_field_name("package")).map(|package| ctx.text(package));
            emit_type_ref(ctx.text(node).trim(), package, line, ctx);
        }
        // The type that another one stands for (`type Handler = http.Handler`) is its field `=`. That of the elements of a
        // `type RouteList []Route` is the field `[]`, what comes from a `type Events chan Event` the field `<-`, and the type that
        // `type Seconds time.Duration` has the values of the field `~`.
        "type_spec" | "type_alias" => {
            let (Some(name), Some(tn)) =
                (node.child_by_field_id(ctx.ids.f_name), node.child_by_field_id(ctx.ids.f_type))
            else {
                return;
            };
            // The grammar knows no alias with type parameters, `type Set[T any] = coll.Set[T]`.
            let is_alias = kind == "type_alias" || ctx.source[name.end_byte()..tn.start_byte()].trim_end().ends_with('=');
            if matches!(ctx.kind_of(tn), "struct_type" | "interface_type") {
                for ty in go_types_inside(tn, ctx).into_iter().filter(|ty| ty.contains('/') || ty == "error") {
                    ctx.field_types.push((ctx.text(name).to_string(), GO_INSIDE.to_string(), ty));
                }
                return;
            }
            let ty = match ctx.kind_of(tn) {
                // Also `type Key = string`.
                "type_identifier" if is_alias => ctx.text(tn).to_string(),
                _ => written_type(ctx.text(tn)),
            };
            let mark = match ty.get(..2) {
                _ if is_alias => "=",
                Some(mark @ ("[]" | "<-")) => mark,
                _ => "~",
            };
            let ty = ty.strip_prefix(mark).unwrap_or(&ty);
            if !ty.is_empty() {
                ctx.field_types.push((ctx.text(name).trim().to_string(), mark.to_string(), ty.to_string()));
            }
        }
        _ => {}
    }
}

/// Extract GPUI-style `actions!(namespace, [OpenNote, CloseTab, ...])` macro action definitions
/// so `ripgraph impact OpenNote` and `ripgraph query OpenNote` find both definition and usages.
fn extract_rust_actions_macro(node: Node, ctx: &mut ExtractCtx) -> bool {
    let Some(macro_node) = node.child_by_field_id(ctx.ids.f_macro) else {
        return false;
    };
    let raw_name = ctx.text(macro_node).trim();
    let leaf = raw_name.rsplit_cc().next().unwrap_or(raw_name);
    if leaf != "actions" {
        return false;
    }
    let mut tt_node = None;
    let mut cursor = node.walk();
    for ch in node.children(&mut cursor) {
        if ctx.kind_of(ch) == "token_tree" {
            tt_node = Some(ch);
            break;
        }
    }
    let Some(tt) = tt_node else {
        return false;
    };

    // Find inner `[ ... ]` token tree containing the action identifiers
    let mut list_tt = None;
    let mut tc = tt.walk();
    for ch in tt.children(&mut tc) {
        if ctx.kind_of(ch) == "token_tree" && ctx.text(ch).starts_with('[') {
            list_tt = Some(ch);
            break;
        }
    }
    let target_tt = list_tt.unwrap_or(tt);
    let mut found = false;
    let mut lc = target_tt.walk();
    for ch in target_tt.children(&mut lc) {
        if ctx.kind_of(ch) == "identifier" {
            let ident = ctx.text(ch).trim();
            if ident.len() >= 2
                && ident
                    .chars()
                    .next()
                    .map(|c| c.is_ascii_uppercase())
                    .unwrap_or(false)
            {
                let ln = ch.start_position().row + 1;
                ctx.symbols.push(ParsedSymbol {
                    long_header: None,
                    name: ident.to_string(),
                    qualified_name: ctx.qualify(ident),
                    kind: SymbolKind::Struct,
                    start_line: ln,
                    end_line: ln,
                    signature: format!("action {} (via {}!)", ident, raw_name),
                    doc: ctx.doc_above(node.start_position().row + 1),
                    body_snippet: truncate_str(ctx.text(node), 300),
                    exported: true,
                    is_test: ctx.file_is_test || ctx.in_test_depth > 0,
                    supertypes: Vec::new(),
                });
                found = true;
            }
        }
    }
    found
}

fn has_rust_macro_export_attr<'a, 't>(node: Node<'t>, ctx: &ExtractCtx<'a, 't>) -> bool {
    let k_attr = ctx.ids.k_attribute_item;
    let k_lc = ctx.ids.k_line_comment;
    let k_bc = ctx.ids.k_block_comment;
    if let Some(prevs) = ctx.prev_siblings(node) {
        for &sib in prevs.iter().rev() {
            let sk = sib.kind_id();
            if sk == k_attr {
                if ctx.text(sib).contains("macro_export") {
                    return true;
                }
            } else if sk != k_lc && sk != k_bc {
                break;
            }
        }
        return false;
    }
    let mut cur = ctx.prev_sibling_of(node);
    while let Some(sib) = cur {
        let sk = sib.kind_id();
        if sk == k_attr {
            if ctx.text(sib).contains("macro_export") {
                return true;
            }
            cur = sib.prev_sibling();
        } else if sk == k_lc || sk == k_bc {
            cur = sib.prev_sibling();
        } else {
            break;
        }
    }
    false
}

/// Re-parse Rust item-wrapper macros (`cfg_coop! { ... }`, `cfg_rt! { ... }`, `pin_project! { ... }`)
/// by padding newlines to the token tree's starting row so every extracted symbol, call, import,
/// and binding preserves its exact 1-based line number in the original file.
fn try_reparse_rust_item_macro(node: Node, ctx: &mut ExtractCtx) -> bool {
    let Some(macro_node) = ctx.field(node, ctx.ids.f_macro) else {
        return false;
    };
    let raw_name = ctx.text(macro_node).trim();
    let leaf = raw_name.rsplit_cc().next().unwrap_or(raw_name);
    let is_item_wrapper = (leaf.starts_with("cfg_") && leaf != "cfg_if")
        || matches!(leaf, "pin_project" | "pin_project_lite");
    if !is_item_wrapper {
        return false;
    }

    let mut tt_node = None;
    let mut cursor = node.walk();
    let k_tt = ctx.ids.k_token_tree;
    for ch in node.children(&mut cursor) {
        if ch.kind_id() == k_tt {
            tt_node = Some(ch);
            break;
        }
    }
    let Some(tt) = tt_node else {
        return false;
    };
    let start_b = tt.start_byte();
    let end_b = tt.end_byte();
    if end_b <= start_b + 2 || end_b > ctx.source.len() {
        return false;
    }
    let raw_tt = &ctx.source[start_b..end_b];
    if !raw_tt.starts_with('{') || !raw_tt.ends_with('}') {
        return false;
    }
    let inner = &ctx.source[start_b + 1..end_b - 1];
    let has_item_kw = inner.contains("fn ")
        || inner.contains("struct ")
        || inner.contains("enum ")
        || inner.contains("trait ")
        || inner.contains("impl ")
        || inner.contains("impl<")
        || inner.contains("type ")
        || inner.contains("const ")
        || inner.contains("static ")
        || inner.contains("mod ")
        || inner.contains("use ")
        || inner.contains("macro_rules!");
    if !has_item_kw {
        return false;
    }

    let mut padded = String::with_capacity(tt.start_position().row + inner.len());
    for _ in 0..tt.start_position().row {
        padded.push('\n');
    }
    padded.push_str(inner);

    let sub_tree = TS_PARSER_POOL.with(|pool_cell| {
        let mut pool = pool_cell.borrow_mut();
        match pool.get_mut(&Language::Rust) {
            Some(Ok((parser, _))) => parse_limited(parser, &padded).ok(),
            Some(Err(_)) => None,
            None => {
                let Some(ts_lang) = ts_language(Language::Rust) else {
                    return None;
                };
                let mut parser = Parser::new();
                if let Err(e) = parser.set_language(&ts_lang) {
                    let msg = e.to_string();
                    warn_grammar_failure_once(Language::Rust, &msg);
                    pool.insert(Language::Rust, Err(msg));
                    return None;
                }
                let t = parse_limited(&mut parser, &padded).ok();
                let ids = LangTables::for_language(Language::Rust, &ts_lang);
                pool.insert(Language::Rust, Ok((parser, ids)));
                t
            }
        }
    });
    let Some(sub_tree) = sub_tree else {
        return false;
    };

    let mut sub_ctx = ExtractCtx {
        source: &padded,
        lines: padded.lines().collect(),
        language: Language::Rust,
        ids: ctx.ids,
        file_is_test: ctx.file_is_test,
        in_test_depth: ctx.in_test_depth,
        in_type_checking_depth: 0,
        in_ambient_depth: 0,
        in_ts_type_depth: 0,
        ts_decorated_class_depth: 0,
        in_anon_class_depth: 0,
        java_anon_types: Vec::new(),
        loaded_imports: Vec::new(),
        java_locals: Vec::new(),
        cpp_template_params: Vec::new(),
        java_type_vars: Vec::new(),
        cpp_objects: FastMap::default(),
        binding_lines: FastMap::default(),
        same_type_lines: Vec::new(),
        kotlin_its: FastSet::default(),
        untyped_locals: Vec::new(),
        cpp_plain_globals: Default::default(),
        in_interface_depth: 0,
        symbols: Vec::new(),
        imports: Vec::new(),
        calls: Vec::new(),
        local_bindings: Vec::new(),
        local_binding_index: FastMap::default(),
        field_types: Vec::new(),
        literals: Vec::new(),
        scope_stack: ctx.scope_stack.clone(),
        scope_is_namespace: ctx.scope_is_namespace.clone(),
        active_fn_stack: Vec::new(),
        fn_nodes: Vec::new(),
        fn_scopes: Vec::new(),
        seen_fns: Default::default(),
        repeated_fns: Default::default(),
        inner_fns: Vec::new(),
        js_untyped: Vec::new(),
        js_members: Default::default(),
        macro_depth: ctx.macro_depth + 1,
        ruby_locals: FastMap::default(),
        ruby_loose: Vec::new(),
        ruby_lets: FastSet::default(),
        rust_inline_mods: FastSet::default(),
        seen_type_refs: FastSet::default(),
        local_reexports: FastSet::default(),
        ts_value_idents: FastSet::default(),
        ts_decorated_param_types: FastSet::default(),
        local_fn_lines: FastMap::default(),
        js_entries: FastSet::default(),
        js_prototypes: FastMap::default(),
        nested_spans: Vec::new(),
        cs_mock_types: HashMap::new(),
        cs_type_aliases: HashMap::new(),
        cs_mock_lambdas: Vec::new(),
        returned_idents: FastSet::default(),
        py_inner: FastSet::default(),
        returned: FastMap::default(),
        local_obj_return_idents: FastMap::default(),
        js_given: Default::default(),
        ts_members: Vec::new(),
        ts_method_last_idx: FastMap::default(),
        ts_class_body_methods: std::cell::RefCell::new(FastMap::default()),
        ancestors: Vec::with_capacity(64),
        sibling_arena: Vec::with_capacity(64),
        swift_params: Vec::new(),
        extension_bases: Vec::new(),
        broken: FastMap::default(),
    };
    walk_node(sub_tree.root_node(), &mut sub_ctx);

    if sub_ctx.symbols.is_empty() && sub_ctx.imports.is_empty() && sub_ctx.calls.is_empty() {
        return false;
    }
    ctx.symbols.extend(sub_ctx.symbols);
    ctx.imports.extend(sub_ctx.imports);
    ctx.calls.extend(sub_ctx.calls);
    for (scope, var, ty) in sub_ctx.local_bindings {
        ctx.push_local_binding(scope, var, ty);
    }
    ctx.field_types.extend(sub_ctx.field_types);
    ctx.literals.extend(sub_ctx.literals);
    true
}

fn is_rust_keyword(s: &str) -> bool {
    matches!(
        s,
        "if" | "else"
            | "match"
            | "while"
            | "for"
            | "loop"
            | "let"
            | "mut"
            | "fn"
            | "pub"
            | "return"
            | "Some"
            | "None"
            | "Ok"
            | "Err"
            | "vec"
    )
}

fn strip_trailing_call_args(mut s: &str) -> &str {
    loop {
        let t = s.trim().trim_end_matches('?').trim_end_matches('!').trim();
        let (open_ch, close_ch) = if t.ends_with(')') {
            (b'(', b')')
        } else if t.ends_with(']') {
            (b'[', b']')
        } else {
            return t;
        };
        // Find matching '(' or '[' for the trailing ')' or ']'
        // Handles `GenericModel[list[T]](x=1)` -> `GenericModel` and `RootModel[Model](m)` -> `RootModel`.
        let bytes = t.as_bytes();
        let mut depth = 0i32;
        let mut open_idx = None;
        for i in (0..bytes.len()).rev() {
            if bytes[i] == close_ch {
                depth += 1;
            } else if bytes[i] == open_ch {
                depth -= 1;
                if depth == 0 {
                    open_idx = Some(i);
                    break;
                }
            }
        }
        match open_idx {
            Some(idx) if idx > 0 => {
                s = &t[..idx];
            }
            _ => return t,
        }
    }
}

/// `x` for `Some(x)`, `Ok(mut x)` and `x`.
fn rust_unwrapped(pattern: &str) -> &str {
    let pattern = pattern.trim();
    let inner = pattern.strip_prefix("Ok(").or_else(|| pattern.strip_prefix("Some(")).and_then(|inner| inner.strip_suffix(')'));
    inner.unwrap_or(pattern).trim().trim_start_lit("ref ").trim_start_lit("mut ").trim()
}

/// The name of a type that a Rust variable is declared with. `Self` is the type of the `impl`, and a type parameter stands
/// for the trait that it has.
fn rust_local_type(raw: &str, ctx: &ExtractCtx) -> String {
    let ty = crate::rust_types::type_name(raw);
    match (ty.strip_suffix("Self"), ctx.scope_stack.last()) {
        (Some(held_by), Some(class)) if held_by.is_empty() || held_by.ends_with('<') => return format!("{held_by}{class}"),
        _ => {}
    }
    let is_item = |node: &Node| node.child_by_field_name("type_parameters").is_some();
    let items: Vec<Node> = ctx.ancestors.iter().rev().map(|(around, ..)| *around).filter(is_item).collect();
    if items.is_empty() { ty } else { rust_bound_names(&ty, &rust_bounds(&items, ctx)) }
}

/// Rust: what the type parameters of these items are for a call on them, the innermost item first: `S` and `S+Sink+` for
/// `fn search<S>(..) where S: Send + Sink`.
fn rust_bounds<'a>(items: &[Node], ctx: &ExtractCtx<'a, '_>) -> Vec<(&'a str, String)> {
    let mut found: Vec<(&str, String)> = Vec::new();
    for item in items {
        let mut cursor = item.walk();
        let lists = item.named_children(&mut cursor).filter(|part| matches!(ctx.kind_of(*part), "type_parameters" | "where_clause"));
        for list in lists {
            let mut cursor = list.walk();
            for parameter in list.named_children(&mut cursor) {
                // `<S: Sink>` and `where S: Sink`
                let name = parameter.child_by_field_id(ctx.ids.f_name).or_else(|| parameter.child_by_field_name("left"));
                let Some(name) = name.filter(|_| matches!(ctx.kind_of(parameter), "type_parameter" | "where_predicate")) else { continue };
                let bounds = parameter.child_by_field_name("bounds");
                let is_trait = |bound: &Node| matches!(ctx.kind_of(*bound), "type_identifier" | "scoped_type_identifier" | "generic_type" | "function_type");
                let traits = (0..bounds.map_or(0, |bounds| bounds.named_child_count())).filter_map(|at| bounds?.named_child(at as u32));
                let name = ctx.text(name);
                let bound = crate::rust_types::bound_type(name, traits.filter(is_trait).map(|bound| ctx.text(bound)));
                match found.iter_mut().find(|(known, _)| *known == name) {
                    // `fn run<S>(..) where S: Sink`
                    Some((_, known)) if known.len() == name.len() + 1 => *known = bound,
                    Some(_) => {}
                    None => found.push((name, bound)),
                }
            }
        }
    }
    // `I: IntoIterator<Item = G>, G: AsRef<Glob>`
    for _ in 0..2 {
        let whole = found.clone();
        for (_, bound) in &mut found {
            *bound = rust_bound_names(bound, &whole);
        }
    }
    found
}

/// Rust: `Vec<S+Sink+` for `Vec<S`, with what the type parameters in it are.
fn rust_bound_names(ty: &str, bounds: &[(&str, String)]) -> String {
    let is_sign = |c: char| matches!(c, '<' | '(' | ',');
    let parts = ty.split_inclusive(is_sign).map(|part| {
        let name = part.trim_end_matches(is_sign);
        let plain = name.strip_suffix(crate::rust_types::BOUND).unwrap_or(name);
        let bound = bounds.iter().find(|(parameter, _)| *parameter == plain).map_or(name, |(_, bound)| bound);
        [bound, &part[name.len()..]].concat()
    });
    parts.collect()
}

/// Rust: a field whose type is a type parameter without a bound in the `struct` has the traits that the parameter has in
/// the `impl` blocks of the type: `struct Core<S> { sink: S }` and `impl<S: Sink> Core<S>`.
fn bind_rust_parameters(field_types: &mut Vec<(String, String, String)>) {
    let mut bounds: HashMap<String, Vec<(String, String)>> = HashMap::new();
    field_types.retain(|(class, field, bound)| {
        let Some(parameter) = field.strip_prefix(RUST_PARAMETER) else { return true };
        let known = bounds.entry(class.clone()).or_default();
        let is_traits = |bound: &str| bound.ends_with(crate::rust_types::BOUND);
        match known.iter_mut().find(|(name, _)| name == parameter) {
            Some((_, other)) if other == bound => {}
            // `impl<S: Read> Core<S>` and `impl<S: Sink> Core<S>`
            Some((_, other)) if is_traits(other) && is_traits(bound) => other.push_str(&bound[parameter.len() + 1..]),
            Some((_, other)) => *other = format!("{parameter}{}", crate::rust_types::BOUND),
            None => known.push((parameter.to_string(), bound.clone())),
        }
        false
    });
    for (class, _, ty) in field_types {
        if let Some(bounds) = bounds.get(class) {
            let bounds: Vec<_> = bounds.iter().map(|(name, bound)| (name.as_str(), bound.clone())).collect();
            *ty = rust_bound_names(ty, &bounds);
        }
    }
}

/// Rust: the variable of `x`, `&x` or `Some(x)` has the type `ty`. Of the others in a pattern nothing is known.
fn bind_rust_value<'t>(pattern: Node<'t>, ty: Option<String>, ctx: &mut ExtractCtx<'_, 't>) {
    let var = rust_unwrapped(ctx.text(pattern).trim_start_matches('&'));
    if is_ident(var) && var.starts_with(|c: char| c.is_ascii_lowercase()) {
        ctx.bind_local(var, ty.unwrap_or_default());
        return;
    }
    let mut tuple = pattern;
    while matches!(ctx.kind_of(tuple), "match_pattern" | "reference_pattern") || rust_unwrapped(ctx.text(tuple)).len() < ctx.text(tuple).len() {
        let Some(inner) = tuple.named_child_count().checked_sub(1).and_then(|last| tuple.named_child(last as u32)) else { break };
        tuple = inner;
    }
    if let ("tuple_pattern", Some(ty)) = (ctx.kind_of(tuple), ty) {
        let mut cursor = tuple.walk();
        let parts: Vec<Node> = tuple.children(&mut cursor).collect();
        let mut at = Some(0);
        for part in parts {
            match ctx.kind_of(part) {
                "," => at = at.map(|at| at + 1),
                // `(first, .., last)`
                "remaining_field_pattern" => at = None,
                _ if !part.is_named() => {}
                _ => {
                    let path = at.map(|at| match ty.strip_prefix(VALUE_PATH) {
                        Some(path) => format!("{VALUE_PATH}{path}.{at}"),
                        None => format!("{VALUE_PATH}={ty}.{at}"),
                    });
                    bind_rust_value(part, path, ctx);
                }
            }
        }
    } else {
        ctx.bind_rust_pattern(pattern);
    }
}

/// Rust: the type of what `.map(..)` and the like give to their closure.
fn rust_closure_value(parameters: Node, ctx: &ExtractCtx) -> Option<String> {
    let closure = parameters.parent()?;
    let call = closure.parent()?.parent().filter(|call| ctx.kind_of(*call) == "call_expression")?;
    let function = call.child_by_field_id(ctx.ids.f_function)?;
    let name = called_name(function, ctx).filter(|name| crate::rust_types::gives_to_closure(name))?;
    path_binding(format!("{}.{name}(|)", value_path(called_on(function, ctx)?, ctx)?), ctx)
}

/// What a local with this value has for a type: a type, or the path to the value (`VALUE_PATH`).
fn value_type(value: Node, ctx: &ExtractCtx) -> Option<String> {
    match ctx.language {
        Language::Rust => rust_arm_type(value, ctx, 0),
        _ => path_binding(value_path(value, ctx)?, ctx),
    }
}

/// Rust: every arm of an `if` or a `match` has the same type, so one of a known type is enough.
fn rust_arm_type(value: Node, ctx: &ExtractCtx, depth: usize) -> Option<String> {
    let of = |arm: Node| if depth < 4 { rust_arm_type(arm, ctx, depth + 1) } else { None };
    fn last(block: Node<'_>) -> Option<Node<'_>> {
        block.named_child(block.named_child_count().checked_sub(1)? as u32)
    }
    match ctx.kind_of(value) {
        "if_expression" => {
            let then = value.child_by_field_id(ctx.ids.f_consequence).and_then(of);
            then.or_else(|| of(last(value.child_by_field_id(ctx.ids.f_alternative)?)?))
        }
        "block" => last(value).and_then(of),
        "unsafe_block" => last(value).and_then(of),
        "match_expression" => {
            let matched = value.child_by_field_id(ctx.ids.f_value)?;
            let body = value.child_by_field_id(ctx.ids.f_body)?;
            let mut cursor = body.walk();
            let arms: Vec<Node> = body.named_children(&mut cursor).filter(|arm| ctx.kind_of(*arm) == "match_arm").collect();
            arms.into_iter().find_map(|arm| {
                let gives = arm.child_by_field_id(ctx.ids.f_value)?;
                // `Some(shell) => shell`
                let pattern = arm.child_by_field_id(ctx.ids.f_pattern).map_or("", |pattern| ctx.text(pattern));
                let is_same = rust_unwrapped(pattern) == ctx.text(gives).trim();
                of(if is_same { matched } else { gives })
            })
        }
        kind => {
            let path = value_path(value, ctx)?;
            // Not a variable of the arm, which is not known yet. `None` has no name for its type.
            let first = path.split('.').next()?;
            let is_name = is_ident(first) && first != "self";
            let is_known = !is_name || (depth == 0 || ctx.lookup_local_type(first).is_some()) && kind != "scoped_identifier";
            let is_constant = first.starts_with(|c: char| c.is_ascii_uppercase()) && is_name;
            path_binding(path, ctx).filter(|_| is_known && !is_constant)
        }
    }
}

fn path_binding(path: String, ctx: &ExtractCtx) -> Option<String> {
    let (first, steps) = path.split_once('.').unwrap_or((&path, ""));
    if let (Some(ty), "") = (first.strip_prefix('='), steps) {
        return Some(ty.to_string());
    }
    let is_variable = is_ident(first) && !matches!(first, "self" | "this" | "cls");
    // It can be the variable that is declared here: `let writer = writer.clone();`
    let start = match ctx.lookup_local_type(first).filter(|_| is_variable) {
        None => first.to_string(),
        Some(ty) if ty.is_empty() => return None,
        Some(ty) if steps.is_empty() => return Some(ty),
        Some(ty) => match ty.strip_prefix(VALUE_PATH) {
            Some(path) => path.to_string(),
            None if ty.starts_with('@') => return None,
            None => format!("={ty}"),
        },
    };
    let path = if steps.is_empty() { start } else { format!("{start}.{steps}") };
    (path.len() <= 160).then(|| format!("{VALUE_PATH}{path}"))
}

/// `Arc::new(writer)`, `Some(writer)`: the value is a `writer` as far as a call on it goes.
fn rust_wraps(function: &str) -> bool {
    let short = function.strip_prefix("std::").map_or(function, |path| path.split_once("::").map_or(path, |(_, short)| short));
    matches!(
        short,
        "Some" | "Ok" | "Arc::new" | "Rc::new" | "Box::new" | "Mutex::new" | "RwLock::new" | "RefCell::new" | "Cell::new" | "Arc::clone"
            | "Rc::clone" | "Cow::Borrowed" | "Cow::Owned"
    )
}

/// Methods that `clean_receiver` leaves out: `x.unwrap().run()` is a call on `x`.
fn rust_step_is_same_value(name: &str) -> bool {
    matches!(name, "unwrap" | "expect" | "clone" | "as_ref" | "as_mut")
}

/// Methods of `Result`, `Option`, a guard or any value that give the same type, as far as a call on
/// it goes.
pub(crate) fn rust_step_keeps_type(name: &str) -> bool {
    matches!(
        name,
        "unwrap"
            | "expect"
            | "unwrap_or"
            | "unwrap_or_else"
            | "unwrap_or_default"
            | "map_err"
            | "context"
            | "with_context"
            | "ok"
            | "clone"
            | "as_ref"
            | "as_mut"
            | "borrow"
            | "borrow_mut"
            | "lock"
            | "take"
            | "replace"
            | "cloned"
            | "copied"
            | "to_owned"
            | "as_deref"
            | "as_deref_mut"
            | "filter"
            | "or"
            | "or_else"
            | "ok_or"
            | "ok_or_else"
            | "inspect"
            | "inspect_err"
            | "insert"
            | "get_or_insert"
            | "get_or_insert_with"
    )
}

fn is_rust_method_call_result(callee: &str) -> bool {
    let Some((lhs, _)) = callee.rsplit_once('.') else {
        return false;
    };
    let mut rest = lhs.trim();
    loop {
        let head = strip_trailing_call_args(rest);
        let is_call = head.len() < rest.len() && rest.trim_end_matches('?').trim_end().ends_with(')');
        let Some((before, name)) = head.rsplit_once('.') else {
            return false;
        };
        if matches!(name.trim(), "unwrap" | "expect" | "clone" | "as_ref" | "as_mut" | "await") {
            rest = before;
            continue;
        }
        return is_call && is_ident(name.trim());
    }
}

fn clean_receiver(raw: &str) -> String {
    let trimmed = raw
        .trim()
        .trim_start_lit("self.")
        .trim_start_lit("this.")
        .trim_start_matches('&')
        .trim_start_matches('*');

    // Handle `new AuthService(...)` or `(new AuthService(...))`
    let unwrapped = trimmed.trim_start_matches('(').trim();
    if let Some(after_new) = unwrapped.strip_prefix("new ") {
        let ty = after_new
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .next()
            .unwrap_or("");
        if !ty.is_empty() {
            return ty.to_string();
        }
    }

    // Handle chained calls like `Account::open(&path)?` or `Account::open(&path).unwrap()`
    let mut stripped = strip_trailing_call_args(trimmed);
    loop {
        let next = stripped
            .strip_suffix(".unwrap")
            .or_else(|| stripped.strip_suffix(".expect"))
            .or_else(|| stripped.strip_suffix(".clone"))
            .or_else(|| stripped.strip_suffix(".as_ref"))
            .or_else(|| stripped.strip_suffix(".as_mut"))
            .or_else(|| stripped.strip_suffix(".await"));
        match next {
            Some(rest) => stripped = strip_trailing_call_args(rest),
            None => break,
        }
    }
    if let Some((ty_part, method_part)) = stripped.rsplit_once_cc() {
        let ty_clean = ty_part
            .rsplit(|c: char| !c.is_alphanumeric() && c != '_')
            .find(|s| !s.is_empty())
            .unwrap_or("");
        let meth_clean = method_part.split('<').next().unwrap_or(method_part).trim();
        let looks_ctor = matches!(
            meth_clean,
            "new" | "open" | "create" | "default" | "connect" | "load" | "build" | "parse" | "try_new"
        ) || meth_clean.starts_with("from_")
            || meth_clean.starts_with("with_");
        if looks_ctor
            && ty_clean
                .chars()
                .next()
                .map(|c| c.is_ascii_uppercase())
                .unwrap_or(false)
        {
            return ty_clean.to_string();
        }
    }

    // Take rightmost identifier of the stripped chain (`this.authService` -> `authService`, `self.control()` -> `control`)
    stripped
        .rsplit(|c: char| !c.is_alphanumeric() && c != '_')
        .find(|s| !s.is_empty())
        .unwrap_or("")
        .to_string()
}

/// The type in `&'a mut T`, or what kind of type it is when it has no name.
fn rust_owner_name(raw: &str) -> String {
    let mut ty = raw.trim();
    loop {
        let shorter = ty.trim_start_matches(['&', '*']).trim_start().trim_start_lit("mut ").trim_start_lit("const ").trim_start_lit("dyn ").trim_start();
        let shorter = match shorter.strip_prefix('\'') {
            Some(rest) => rest.trim_start_matches(|c: char| c.is_alphanumeric() || c == '_').trim_start(),
            None => shorter,
        };
        if shorter.len() == ty.len() {
            break;
        }
        ty = shorter;
    }
    let name = clean_type_name(ty);
    if !name.is_empty() {
        return name;
    }
    match ty.chars().next() {
        Some('[') => "slice",
        Some('(') => "tuple",
        _ => "value",
    }
    .to_string()
}

fn clean_type_name(raw: &str) -> String {
    let trimmed = raw.trim().trim_start_matches(':').trim();
    // Reject function types (`(...args: unknown[]) => unknown`), object types (`{ a: number }`),
    // and tuple/array literal types (`[string, number]`) so they never corrupt bindings/field_types.
    if trimmed.is_empty()
        || trimmed.starts_with('(')
        || trimmed.starts_with('{')
        || trimmed.starts_with('[')
        || trimmed.contains("=>")
    {
        return String::new();
    }
    let mut unwrapped_py = trimmed
        .trim_start_lit("typing.")
        .trim_start_lit("typing_extensions.")
        .trim_start_lit("t.");
    for py_wrap in [
        "Annotated[",
        "Optional[",
        "Final[",
        "ClassVar[",
        "Required[",
        "NotRequired[",
        "Type[",
    ] {
        if let Some(inner) = unwrapped_py.strip_prefix(py_wrap) {
            unwrapped_py = inner.split(',').next().unwrap_or(inner).trim();
            break;
        }
    }
    let s = unwrapped_py
        .trim_start_matches('&')
        .trim_start_lit("mut ")
        .trim_start_lit("readonly ")
        .trim_start_lit("Option<")
        .trim_start_lit("Result<")
        .trim_start_lit("Arc<")
        .trim_start_lit("Box<")
        .trim_start_lit("Vec<")
        .trim_start_lit("Promise<")
        .trim_start_lit("Readonly<")
        .trim_start_lit("Partial<")
        .trim_start_lit("Required<")
        .trim_start_lit("Array<")
        .split('<')
        .next()
        .unwrap_or("")
        .split('[')
        .next()
        .unwrap_or("")
        .split('|')
        .next()
        .unwrap_or("")
        .split('&')
        .next()
        .unwrap_or("")
        .trim()
        .trim_end_lit("[]")
        .trim_end_matches(|c| c == '>' || c == ']' || c == '?' || c == ';' || c == ',')
        .trim();
    let base = s
        .rsplit_cc()
        .next()
        .unwrap_or(s)
        .rsplit('.')
        .next()
        .unwrap_or(s)
        .trim();
    if is_ident(base) {
        base.to_string()
    } else {
        String::new()
    }
}

/// The name between backticks: `in` can be a name in Kotlin and Swift if it has them.
fn unquoted(name: &str) -> &str {
    name.strip_prefix('`').and_then(|n| n.strip_suffix('`')).unwrap_or(name)
}

/// The name of a Kotlin or Swift declaration, or of a Kotlin call. One in backticks can be a sentence: a test.
fn declared_name(text: &str) -> Option<&str> {
    let text = text.trim();
    let name = unquoted(text);
    (is_ident(name) || name.len() < text.len() && !name.trim().is_empty() && !name.contains("::") && !name.contains('`')).then_some(name)
}

fn is_ident(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .next()
            .map(|c| c.is_alphabetic() || c == '_' || c == '$')
            .unwrap_or(false)
        && s.chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '$')
}

/// JS: whether `expect(..)` is not the one of the test library.
fn is_own_expect(name: &str, ctx: &ExtractCtx) -> bool {
    name == "expect" && ctx.language.is_js() && ctx.lookup_local_type(name).is_some_and(|ty| ty.starts_with("@fn:"))
}

fn is_noise_call_with_recv(lang: Language, name: &str, receiver: Option<&str>) -> bool {
    // A package of Go can have its own `join` or `contains`.
    if lang == Language::Go {
        return receiver.is_none() && matches!(name, "len" | "append" | "println");
    }
    if matches!(
        lang,
        Language::Php
            | Language::Ruby
            | Language::Java
            | Language::CSharp
            | Language::C
            | Language::Cpp
            | Language::Kotlin
            | Language::Swift
    ) {
        return false;
    }
    let Some(r) = receiver else {
        // Nothing but a function of the project has the name `trim` or `slice` with no value before it.
        return match lang {
            Language::Python => matches!(name, "len" | "map" | "filter"),
            Language::Rust => matches!(name, "Some" | "None" | "Ok" | "Err" | "println"),
            Language::JavaScript | Language::TypeScript | Language::Tsx => name == "expect",
            _ => is_noise_call(lang, name),
        };
    };
    let rt = r.trim();
    let tail = rt.rsplit(['.', ':']).next().unwrap_or(rt).trim();
    let is_explicit_self_or_type = matches!(rt, "$this" | "cls" | "parent" | "static")
        || matches!(tail, "this" | "self" | "Self" | "super")
        || tail.starts_with(|c: char| c.is_ascii_uppercase());
    !is_explicit_self_or_type && is_noise_call(lang, name)
}

fn is_noise_call(lang: Language, name: &str) -> bool {
    if matches!(
        lang,
        Language::Php
            | Language::Ruby
            | Language::Java
            | Language::CSharp
            | Language::C
            | Language::Cpp
            | Language::Kotlin
            | Language::Swift
    ) {
        return false;
    }
    if lang == Language::JavaScript && name == "clone" {
        return false;
    }
    if name == "to_string" {
        return lang == Language::Rust;
    }
    matches!(
        name,
        "len"
            | "push"
            | "pop"
            | "map"
            | "filter"
            | "forEach"
            | "reduce"
            | "toString"
            | "clone"
            | "unwrap"
            | "expect"
            | "ok"
            | "err"
            | "Some"
            | "None"
            | "Ok"
            | "Err"
            | "println"
            | "join"
            | "split"
            | "trim"
            | "slice"
            | "has"
            | "keys"
            | "values"
            | "entries"
            | "is_empty"
            | "contains"
            | "starts_with"
            | "ends_with"
            | "as_str"
            | "into"
            | "from"
            | "iter"
            | "collect"
            | "append"
            | "extend"
    )
}

fn is_inside_import_or_export<'a, 't>(node: Node<'t>, ctx: &ExtractCtx<'a, 't>) -> bool {
    let mut cur = ctx.parent_of(node);
    for _ in 0..4 {
        let Some(p) = cur else {
            break;
        };
        if matches!(
            ctx.kind_of(p),
            "import_statement"
                | "export_statement"
                | "import_spec"
                | "import_declaration"
                | "use_declaration"
                | "preproc_include"
        ) {
            return true;
        }
        cur = ctx.parent_of(p);
    }
    false
}

/// Extract Jest/Vitest/Mocha test suite or test case labels in JS/TS test files.
/// Returns `(is_suite, label, emit_symbol)`:
/// - `describe('Suite', ...)` / `context(...)` -> `(true, "Suite", false)` (pushes scope)
/// - `it('should work', ...)` / `test(...)` -> `(false, "it(\"should work\")", true)` (emits test symbol + fn scope)
/// - `beforeEach(...)` / `afterEach(...)` / `beforeAll` / `afterAll` -> `(false, "beforeEach", false)` (fn scope only)
const JS_TEST_HOOKS: [&str; 4] = ["beforeEach", "afterEach", "beforeAll", "afterAll"];

/// JS: the name of what is around a test, `tests` for `tests::describe:cross::it("b")`.
pub(crate) fn around_js_test(qname: &str) -> Option<&str> {
    let (mut around, test) = qname.rsplit_once_cc()?;
    if !test.starts_with("it(\"") && !test.starts_with("test(\"") && !JS_TEST_HOOKS.contains(&test) {
        return None;
    }
    let is_suite = |part: &str| ["describe:", "context:", "suite:"].iter().any(|suite| part.starts_with(suite));
    while let Some((outer, _)) = around.rsplit_once_cc().filter(|(_, part)| is_suite(part)) {
        around = outer;
    }
    Some(around)
}

fn extract_js_test_block(node: Node, ctx: &ExtractCtx) -> Option<(bool, String, bool)> {
    let func_node = node.child_by_field_id(ctx.ids.f_function)?;
    let func_txt = ctx.text(func_node).trim();
    let head = func_txt.split('.').next().unwrap_or(func_txt).trim();
    let is_suite = matches!(head, "describe" | "context" | "suite");
    let is_case = matches!(head, "it" | "test");
    let is_hook = JS_TEST_HOOKS.contains(&head);
    if !is_suite && !is_case && !is_hook {
        return None;
    }

    let args = node.child_by_field_id(ctx.ids.f_arguments)?;
    // Confirm a callback function exists among arguments so we don't match plain helper calls
    let mut has_callback = false;
    let mut first_str: Option<String> = None;
    let mut cursor = args.walk();
    for ch in args.named_children(&mut cursor) {
        if first_str.is_none()
            && matches!(ctx.kind_of(ch), "string" | "template_string")
        {
            let raw = ctx
                .text(ch)
                .trim_matches(|c| c == '"' || c == '\'' || c == '`')
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            if !raw.is_empty() {
                first_str = Some(truncate_str(&raw, 48));
            }
        }
        if matches!(ctx.kind_of(ch), "arrow_function" | "function_expression" | "function") {
            has_callback = true;
        }
    }
    if !has_callback {
        return None;
    }

    if is_hook {
        return Some((false, head.to_string(), false));
    }
    let desc = first_str?;
    if is_suite {
        Some((true, format!("{}:{}", head, desc), false))
    } else {
        Some((false, format!("{}(\"{}\")", head, desc), true))
    }
}

fn is_interesting_literal(s: &str) -> bool {
    if s.len() < 5 || s.len() > 80 || s.contains('\n') || s.contains(' ') {
        return false;
    }
    // Reject Node/Bun/NPM/URI schemes and common package/file extensions
    if s.starts_with("node:")
        || s.starts_with("npm:")
        || s.starts_with("bun:")
        || s.starts_with("jsr:")
        || s.starts_with("file:")
        || s.starts_with("data:")
        || s.starts_with("mailto:")
    {
        return false;
    }
    // API routes (`/api/...`, `/v1/...`)
    if s.starts_with('/') && s.matches('/').count() >= 2 && !s.contains("//") {
        return s
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '-' | ':' | '{' | '}' | '.'));
    }
    // Dotted or colon-delimited event names (`order.created`, `user:updated`)
    if s.starts_with('.') || s.ends_with('.') || s.starts_with(':') || s.ends_with(':') {
        return false;
    }
    if s.contains("..") || s.contains("::") || s.contains("http:") || s.contains("https:") {
        return false;
    }
    if (s.contains('.') || s.contains(':'))
        && !s.contains('/')
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | ':' | '_' | '-'))
        && !s.ends_with(".ts")
        && !s.ends_with(".tsx")
        && !s.ends_with(".js")
        && !s.ends_with(".jsx")
        && !s.ends_with(".mjs")
        && !s.ends_with(".cjs")
        && !s.ends_with(".py")
        && !s.ends_with(".rs")
        && !s.ends_with(".go")
        && !s.ends_with(".cs")
        && !s.ends_with(".java")
        && !s.ends_with(".json")
        && !s.ends_with(".toml")
        && !s.ends_with(".yaml")
        && !s.ends_with(".yml")
        && !s.ends_with(".md")
        && !s.ends_with(".db")
        && !s.ends_with(".io")
        && !s.ends_with(".graphql")
        && !s.ends_with(".gql")
        && !s.ends_with(".css")
        && !s.ends_with(".scss")
        && !s.ends_with(".html")
        && !s.ends_with(".svg")
        && !s.ends_with(".png")
        && !s.ends_with(".xml")
        && !s.ends_with(".txt")
        && !s.ends_with(".env")
        && !s.ends_with(".map")
    {
        let sep = if s.contains('.') { '.' } else { ':' };
        let parts: Vec<&str> = s.split(sep).collect();
        return parts.len() == 2
            && parts.iter().all(|p| {
                p.len() >= 2 && p.chars().next().map(|c| c.is_ascii_alphabetic()).unwrap_or(false)
            });
    }
    false
}

fn collapse_whitespace(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for (i, w) in raw.split_whitespace().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        out.push_str(w);
    }
    out
}

/// Single-pass equivalent of `truncate_str(&raw.split_whitespace().take(max_words).collect::<Vec<_>>().join(" "), max_chars)`.
fn collapse_and_truncate(raw: &str, max_words: usize, max_chars: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(2).min(4096)));
    if raw.is_ascii() {
        let is_space = |c: u8| matches!(c, b' ' | b'\t'..=b'\r');
        let mut rest = raw;
        for _ in 0..max_words {
            let Some(from) = rest.bytes().position(|c| !is_space(c)) else { break };
            rest = &rest[from..];
            let (word, after) = rest.split_at(rest.bytes().position(is_space).unwrap_or(rest.len()));
            rest = after;
            let gap = !out.is_empty() as usize;
            if out.len() + gap + word.len() > max_chars {
                out.push_str(&" "[..gap.min(max_chars - out.len())]);
                out.push_str(&word[..max_chars - out.len()]);
                out.pop();
                out.push('…');
                break;
            }
            out.push_str(&" "[..gap]);
            out.push_str(word);
        }
        return out;
    }
    let mut chars = 0usize;
    let mut truncated = false;
    for (wi, word) in raw.split_whitespace().take(max_words).enumerate() {
        if wi > 0 {
            if chars == max_chars {
                truncated = true;
                break;
            }
            out.push(' ');
            chars += 1;
        }
        let len = if word.is_ascii() { word.len() } else { word.chars().count() };
        if len > max_chars - chars {
            out.extend(word.chars().take(max_chars - chars));
            truncated = true;
            break;
        }
        out.push_str(word);
        chars += len;
    }
    if truncated {
        out.pop();
        out.push('…');
    }
    out
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    if s.len() <= max_chars || s.char_indices().nth(max_chars).is_none() {
        return s.to_string();
    }
    let kept = s.char_indices().nth(max_chars.saturating_sub(1)).map_or(s, |(end, _)| &s[..end]);
    [kept, "…"].concat()
}

/// Whether a Rust `match` / `if` / block value has an arm or branch whose value is the bare
/// name `var` (`None => summary`): the rebinding then has the type `var` had.
fn rust_value_yields_var(node: Node, var: &str, ctx: &ExtractCtx, depth: usize) -> bool {
    if depth > 8 {
        return false;
    }
    let yields = |n: Node| -> bool {
        let t = ctx.text(n).trim().trim_end_matches(',').trim();
        t == var || rust_value_yields_var(n, var, ctx, depth + 1)
    };
    match ctx.kind_of(node) {
        "match_expression" => {
            let Some(body) = node.child_by_field_id(ctx.ids.f_body) else {
                return false;
            };
            let mut cur = body.walk();
            let arms: Vec<Node> = body.named_children(&mut cur).collect();
            arms.into_iter().any(|arm| {
                ctx.kind_of(arm) == "match_arm"
                    && arm.child_by_field_id(ctx.ids.f_value).is_some_and(yields)
            })
        }
        "if_expression" => {
            node.child_by_field_id(ctx.ids.f_consequence).is_some_and(yields)
                || node.child_by_field_id(ctx.ids.f_alternative).is_some_and(|alt| {
                    let mut cur = alt.walk();
                    let kids: Vec<Node> = alt.named_children(&mut cur).collect();
                    kids.into_iter().any(yields)
                })
        }
        "block" | "unsafe_block" | "async_block" => {
            let count = node.named_child_count();
            count > 0 && node.named_child((count - 1) as u32).is_some_and(yields)
        }
        _ => false,
    }
}

#[cfg(test)]
mod cut_tests {
    use super::*;

    #[test]
    fn a_signature_is_cut_the_same_way_with_and_without_other_letters() {
        for raw in ["", "  ", "ab  cd\n\tef", " a b c d e f", "abcdefghij", "abcde fghij", "abcd efgh ij", "ab é cd", "éàü abcdef"] {
            for (words, chars) in [(3, 100), (100, 5), (100, 4), (2, 6), (100, 9), (0, 9)] {
                let joined = raw.split_whitespace().take(words).collect::<Vec<_>>().join(" ");
                assert_eq!(collapse_and_truncate(raw, words, chars), truncate_str(&joined, chars), "{raw:?} {words} {chars}");
            }
        }
    }
}
