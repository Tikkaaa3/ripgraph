use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::BuildHasher;

/// Deterministic fast hasher backed by `foldhash::fast::FixedState`.
/// Used in resolver/blob maps (never replacing `graph::IdMap`, whose order is output-visible).
#[derive(Clone, Debug)]
pub struct FastBuildHasher(foldhash::fast::FixedState);

impl Default for FastBuildHasher {
    #[inline]
    fn default() -> Self {
        Self(foldhash::fast::FixedState::with_seed(0x9e37_79b9_7f4a_7c15))
    }
}

impl BuildHasher for FastBuildHasher {
    type Hasher = <foldhash::fast::FixedState as BuildHasher>::Hasher;
    #[inline]
    fn build_hasher(&self) -> Self::Hasher {
        self.0.build_hasher()
    }
}

pub type FastMap<K, V> = HashMap<K, V, FastBuildHasher>;
pub type FastSet<T> = HashSet<T, FastBuildHasher>;

pub trait FastCollectionExt {
    fn new() -> Self;
    fn with_capacity(capacity: usize) -> Self;
}

impl<K, V> FastCollectionExt for FastMap<K, V> {
    #[inline]
    fn new() -> Self {
        HashMap::with_hasher(FastBuildHasher::default())
    }
    #[inline]
    fn with_capacity(capacity: usize) -> Self {
        HashMap::with_capacity_and_hasher(capacity, FastBuildHasher::default())
    }
}

impl<T> FastCollectionExt for FastSet<T> {
    #[inline]
    fn new() -> Self {
        HashSet::with_hasher(FastBuildHasher::default())
    }
    #[inline]
    fn with_capacity(capacity: usize) -> Self {
        HashSet::with_capacity_and_hasher(capacity, FastBuildHasher::default())
    }
}

/// Returns true when a symbol signature carries a nested TS/TSX/JS function marker
/// (`@nested ` for strictly local closures, `@escaping ` for closures returned by their owner).
#[inline]
pub fn is_nested_sig(sig: &str) -> bool {
    sig.starts_with("@nested ") || sig.starts_with("@escaping ")
}

/// Whether a method in this file is only a header: in Rust and TypeScript the signature ends with `;` then.
pub(crate) fn is_header_only(path: &str, signature: &str) -> bool {
    let language = || path.rsplit_once('.').map_or(Language::Unknown, |(_, ending)| Language::from_extension(ending));
    signature.ends_with(';') && matches!(language(), Language::Rust | Language::TypeScript | Language::Tsx)
}

/// `@overloads:4 ` before the signature of a TypeScript function: its overload headers begin 4 lines above it.
pub(crate) const OVERLOADS: &str = "@overloads:";

/// The lines of overload headers above a function, and its signature without the note about them.
pub(crate) fn split_overloads(sig: &str) -> (usize, &str) {
    let noted = sig.strip_prefix(OVERLOADS).and_then(|rest| rest.split_once(' '));
    noted.and_then(|(lines, rest)| Some((lines.parse().ok()?, rest))).unwrap_or((0, sig))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    Rust,
    TypeScript,
    Tsx,
    JavaScript,
    Python,
    Go,
    CSharp,
    Java,
    C,
    Cpp,
    Ruby,
    Php,
    Kotlin,
    Swift,
    PowerShell,
    Shell,
    Sql,
    Markdown,
    Unknown,
}

impl Language {
    pub const ALL: &'static [Language] = &[
        Language::Rust,
        Language::TypeScript,
        Language::Tsx,
        Language::JavaScript,
        Language::Python,
        Language::Go,
        Language::CSharp,
        Language::Java,
        Language::C,
        Language::Cpp,
        Language::Ruby,
        Language::Php,
        Language::Kotlin,
        Language::Swift,
        Language::PowerShell,
        Language::Shell,
        Language::Sql,
        Language::Markdown,
    ];

    pub fn from_extension(ext: &str) -> Self {
        match ext.to_ascii_lowercase().as_str() {
            "rs" => Language::Rust,
            "ts" | "mts" | "cts" => Language::TypeScript,
            "tsx" => Language::Tsx,
            "js" | "mjs" | "cjs" | "jsx" => Language::JavaScript,
            "py" | "pyi" => Language::Python,
            "go" => Language::Go,
            "cs" => Language::CSharp,
            "java" => Language::Java,
            "c" | "h" => Language::C,
            "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" => Language::Cpp,
            "rb" => Language::Ruby,
            "php" => Language::Php,
            "kt" => Language::Kotlin,
            "swift" => Language::Swift,
            "ps1" | "psm1" => Language::PowerShell,
            "sh" | "bash" | "zsh" => Language::Shell,
            "sql" => Language::Sql,
            "md" | "mdx" => Language::Markdown,
            _ => Language::Unknown,
        }
    }

    /// Whether code in `self` can call code in `other` by name: the same language or one family
    /// (TS/JS, C/C++, Java/Kotlin).
    pub fn can_call(self, other: Language) -> bool {
        self.family() == other.family()
    }

    /// One language for all that can use each other's classes.
    pub(crate) fn family(self) -> Self {
        match self {
            _ if self.is_js() => Language::JavaScript,
            _ if self.is_c() => Language::Cpp,
            _ if self.is_jvm() => Language::Java,
            _ => self,
        }
    }

    #[inline]
    pub fn is_js(self) -> bool {
        matches!(self, Language::TypeScript | Language::Tsx | Language::JavaScript)
    }

    /// Whether the type of a local is stored with the lines that it holds on.
    #[inline]
    pub fn types_on_lines(self) -> bool {
        self.is_js() || self.binds_in_blocks() || matches!(self, Language::Cpp | Language::CSharp)
    }

    /// The parser binds its locals with `bind_in_block`.
    #[inline]
    pub fn binds_in_blocks(self) -> bool {
        matches!(self, Language::Go | Language::Java | Language::Kotlin | Language::Rust | Language::Swift)
    }

    #[inline]
    pub fn is_c(self) -> bool {
        matches!(self, Language::C | Language::Cpp)
    }

    #[inline]
    pub fn is_jvm(self) -> bool {
        matches!(self, Language::Java | Language::Kotlin)
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Language::Rust => "rust",
            Language::TypeScript => "typescript",
            Language::Tsx => "tsx",
            Language::JavaScript => "javascript",
            Language::Python => "python",
            Language::Go => "go",
            Language::CSharp => "csharp",
            Language::Java => "java",
            Language::C => "c",
            Language::Cpp => "cpp",
            Language::Ruby => "ruby",
            Language::Php => "php",
            Language::Kotlin => "kotlin",
            Language::Swift => "swift",
            Language::PowerShell => "powershell",
            Language::Shell => "shell",
            Language::Sql => "sql",
            Language::Markdown => "markdown",
            Language::Unknown => "unknown",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s {
            "rust" => Language::Rust,
            "typescript" => Language::TypeScript,
            "tsx" => Language::Tsx,
            "javascript" => Language::JavaScript,
            "python" => Language::Python,
            "go" => Language::Go,
            "csharp" => Language::CSharp,
            "java" => Language::Java,
            "c" => Language::C,
            "cpp" => Language::Cpp,
            "ruby" => Language::Ruby,
            "php" => Language::Php,
            "kotlin" => Language::Kotlin,
            "swift" => Language::Swift,
            "powershell" => Language::PowerShell,
            "shell" => Language::Shell,
            "sql" => Language::Sql,
            "markdown" => Language::Markdown,
            _ => Language::Unknown,
        }
    }

    pub fn is_code(&self) -> bool {
        !matches!(self, Language::Markdown | Language::Unknown)
    }

    #[inline]
    pub fn as_code(&self) -> u8 {
        match self {
            Language::Rust => 0,
            Language::TypeScript => 1,
            Language::Tsx => 2,
            Language::JavaScript => 3,
            Language::Python => 4,
            Language::Go => 5,
            Language::CSharp => 6,
            Language::Java => 7,
            Language::C => 8,
            Language::Cpp => 9,
            Language::Ruby => 10,
            Language::Php => 11,
            Language::PowerShell => 12,
            Language::Shell => 13,
            Language::Sql => 14,
            Language::Markdown => 15,
            Language::Unknown => 16,
            Language::Kotlin => 17,
            Language::Swift => 18,
        }
    }

    #[inline]
    pub fn from_code(code: u8) -> Self {
        match code {
            0 => Language::Rust,
            1 => Language::TypeScript,
            2 => Language::Tsx,
            3 => Language::JavaScript,
            4 => Language::Python,
            5 => Language::Go,
            6 => Language::CSharp,
            7 => Language::Java,
            8 => Language::C,
            9 => Language::Cpp,
            10 => Language::Ruby,
            11 => Language::Php,
            12 => Language::PowerShell,
            13 => Language::Shell,
            14 => Language::Sql,
            15 => Language::Markdown,
            17 => Language::Kotlin,
            18 => Language::Swift,
            _ => Language::Unknown,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SymbolKind {
    Function,
    Method,
    Class,
    Struct,
    Interface,
    Trait,
    Enum,
    TypeAlias,
    Constant,
    Module,
    Heading,
    Field,
    Property,
    Variable,
}

impl SymbolKind {
    #[inline]
    pub fn is_non_callable_member(&self) -> bool {
        matches!(
            self,
            SymbolKind::Field | SymbolKind::Property | SymbolKind::Variable
        )
    }

    /// A symbol with a value: a constant, variable, field or property.
    pub fn has_value(&self) -> bool {
        self.is_non_callable_member() || *self == SymbolKind::Constant
    }

    #[inline]
    pub fn is_callable_or_type(&self) -> bool {
        matches!(
            self,
            SymbolKind::Function
                | SymbolKind::Method
                | SymbolKind::Class
                | SymbolKind::Struct
                | SymbolKind::Interface
                | SymbolKind::Trait
                | SymbolKind::Enum
                | SymbolKind::TypeAlias
        )
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            SymbolKind::Function => "function",
            SymbolKind::Method => "method",
            SymbolKind::Class => "class",
            SymbolKind::Struct => "struct",
            SymbolKind::Interface => "interface",
            SymbolKind::Trait => "trait",
            SymbolKind::Enum => "enum",
            SymbolKind::TypeAlias => "type",
            SymbolKind::Constant => "const",
            SymbolKind::Module => "module",
            SymbolKind::Heading => "heading",
            SymbolKind::Field => "field",
            SymbolKind::Property => "property",
            SymbolKind::Variable => "var",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s {
            "function" => SymbolKind::Function,
            "method" => SymbolKind::Method,
            "class" => SymbolKind::Class,
            "struct" => SymbolKind::Struct,
            "interface" => SymbolKind::Interface,
            "trait" => SymbolKind::Trait,
            "enum" => SymbolKind::Enum,
            "type" => SymbolKind::TypeAlias,
            "const" => SymbolKind::Constant,
            "module" => SymbolKind::Module,
            "heading" => SymbolKind::Heading,
            "field" => SymbolKind::Field,
            "property" => SymbolKind::Property,
            "var" | "variable" => SymbolKind::Variable,
            _ => SymbolKind::Function,
        }
    }

    #[inline]
    pub fn as_code(&self) -> u8 {
        match self {
            SymbolKind::Function => 0,
            SymbolKind::Method => 1,
            SymbolKind::Class => 2,
            SymbolKind::Struct => 3,
            SymbolKind::Interface => 4,
            SymbolKind::Trait => 5,
            SymbolKind::Enum => 6,
            SymbolKind::TypeAlias => 7,
            SymbolKind::Constant => 8,
            SymbolKind::Module => 9,
            SymbolKind::Heading => 10,
            SymbolKind::Field => 11,
            SymbolKind::Property => 12,
            SymbolKind::Variable => 13,
        }
    }

    #[inline]
    pub fn from_code(code: u8) -> Self {
        match code {
            0 => SymbolKind::Function,
            1 => SymbolKind::Method,
            2 => SymbolKind::Class,
            3 => SymbolKind::Struct,
            4 => SymbolKind::Interface,
            5 => SymbolKind::Trait,
            6 => SymbolKind::Enum,
            7 => SymbolKind::TypeAlias,
            8 => SymbolKind::Constant,
            9 => SymbolKind::Module,
            10 => SymbolKind::Heading,
            11 => SymbolKind::Field,
            12 => SymbolKind::Property,
            13 => SymbolKind::Variable,
            _ => SymbolKind::Function,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EdgeKind {
    Imports,
    Calls,
    References,
    Inherits,
    TestOf,
    RouteLink,
    CoChange,
    DocMentions,
}

impl EdgeKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            EdgeKind::Imports => "imports",
            EdgeKind::Calls => "calls",
            EdgeKind::References => "references",
            EdgeKind::Inherits => "inherits",
            EdgeKind::TestOf => "test_of",
            EdgeKind::RouteLink => "route_link",
            EdgeKind::CoChange => "co_change",
            EdgeKind::DocMentions => "doc_mentions",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s {
            "imports" => EdgeKind::Imports,
            "calls" => EdgeKind::Calls,
            "references" => EdgeKind::References,
            "inherits" => EdgeKind::Inherits,
            "test_of" => EdgeKind::TestOf,
            "route_link" => EdgeKind::RouteLink,
            "co_change" => EdgeKind::CoChange,
            "doc_mentions" => EdgeKind::DocMentions,
            _ => EdgeKind::Calls,
        }
    }

    /// Integer storage code in strict ASCII/BINARY sort order of `as_str()`.
    #[inline]
    pub const fn as_code(&self) -> i64 {
        match self {
            EdgeKind::Calls => 0,       // "calls"
            EdgeKind::CoChange => 1,    // "co_change"
            EdgeKind::DocMentions => 2, // "doc_mentions"
            EdgeKind::Imports => 3,     // "imports"
            EdgeKind::Inherits => 4,    // "inherits"
            EdgeKind::References => 5,  // "references"
            EdgeKind::RouteLink => 6,   // "route_link"
            EdgeKind::TestOf => 7,      // "test_of"
        }
    }

    #[inline]
    pub const fn from_code(code: i64) -> Self {
        match code {
            0 => EdgeKind::Calls,
            1 => EdgeKind::CoChange,
            2 => EdgeKind::DocMentions,
            3 => EdgeKind::Imports,
            4 => EdgeKind::Inherits,
            5 => EdgeKind::References,
            6 => EdgeKind::RouteLink,
            7 => EdgeKind::TestOf,
            _ => EdgeKind::Calls,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileRecord {
    pub id: i64,
    pub path: String,
    pub language: Language,
    pub hash: String,
    pub mtime: i64,
    pub line_count: usize,
    pub is_test: bool,
    /// TS/TSX/JS ES module (top-level `import` / `export`, not `.d.ts`, not CommonJS): its non-exported
    /// top-level declarations are invisible to other files.
    pub is_module: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Symbol {
    pub id: i64,
    pub file_id: i64,
    pub file_path: String,
    pub name: String,
    pub qualified_name: String,
    pub kind: SymbolKind,
    pub start_line: usize,
    pub end_line: usize,
    pub signature: String,
    pub doc: String,
    pub exported: bool,
    pub is_test: bool,
}

impl Symbol {
    /// The line on which its text begins: for a TypeScript function that of its first overload header.
    pub fn first_line(&self) -> usize {
        self.start_line.saturating_sub(split_overloads(&self.signature).0)
    }

    pub(crate) fn content_key(&self) -> (&str, usize, &str, &str, usize, &str, &str, &str, bool, bool) {
        (
            &self.file_path, self.start_line, &self.qualified_name, self.kind.as_str(),
            self.end_line, &self.name, &self.signature, &self.doc, self.exported, self.is_test,
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParsedImport {
    pub raw_module: String,
    pub imported_name: Option<String>,
    pub alias: Option<String>,
    pub line: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParsedCall {
    pub caller_qualified_name: String,
    pub receiver: Option<String>,
    pub callee_name: String,
    pub line: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arg_count: Option<u8>,
    /// Swift only: the call's argument shape, one comma-separated item per argument in order.
    /// Each item is the argument label (`_` when unlabeled, `{` for an unlabeled trailing
    /// closure) plus an optional `:` and shape code (`t` tuple literal, `c` closure, `a` array
    /// literal, `e` a dictionary literal or an array whose elements are no tuples, `s` string
    /// literal, `l` other literal). A leading `^` marks a call
    /// written under `await`. In Kotlin they start with `@kargs:`, see `kotlin_overload`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labels: Option<Box<str>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParsedSymbol {
    pub name: String,
    pub qualified_name: String,
    pub kind: SymbolKind,
    pub start_line: usize,
    pub end_line: usize,
    pub signature: String,
    pub doc: String,
    pub body_snippet: String,
    pub exported: bool,
    pub is_test: bool,
    pub supertypes: Vec<String>,
    /// For a function or method whose `signature` was cut before the end of its parameters or
    /// return type: the length of that cut text, and the whole header it was cut from. A marker
    /// (`@nested `) may since have been put before the cut text.
    pub long_header: Option<Box<(usize, String)>>,
}

impl ParsedSymbol {
    /// The signature with its header uncut: what argument counts and types are read from.
    pub fn header(&self) -> std::borrow::Cow<'_, str> {
        let Some((cut_len, full)) = self.long_header.as_deref() else {
            return std::borrow::Cow::Borrowed(&self.signature);
        };
        let marker = self.signature.len().checked_sub(*cut_len).and_then(|n| self.signature.get(..n));
        std::borrow::Cow::Owned(format!("{}{full}", marker.unwrap_or("")))
    }

    /// Ends a TypeScript header without code as `is_header_only` wants it.
    pub(crate) fn mark_header_only(&mut self) {
        self.signature.push(';');
        if let Some((cut_len, full)) = self.long_header.as_deref_mut() {
            *cut_len += 1;
            full.push(';');
        }
    }
}

#[derive(Debug, Clone)]
pub struct ParsedFile {
    pub rel_path: String,
    pub language: Language,
    pub hash: String,
    pub mtime: i64,
    pub mtime_ns: i64,
    pub file_size: i64,
    pub line_count: usize,
    pub is_test: bool,
    /// TS/TSX/JS file with a top-level `import` / `export` statement (see `FileRecord::is_module`).
    pub is_es_module: bool,
    pub symbols: Vec<ParsedSymbol>,
    pub imports: Vec<ParsedImport>,
    pub calls: Vec<ParsedCall>,
    /// Per-function scoped variable -> type/class/module hints: `(scope_qname, var_name, type_hint)`
    pub local_bindings: Vec<(String, String, String)>,
    /// Struct / class / interface field types: `(owner_type, field_name, field_type)`
    pub field_types: Vec<(String, String, String)>,
    /// Route or event string literals (e.g. `"/api/billing/checkout"`, `"order.created"`)
    pub literals: Vec<(String, usize)>,
    /// Bounded full-file text indexed into `files_fts` for whole-file Okapi BM25 retrieval
    pub file_fts_text: String,
    /// True when the tree-sitter parse tree contained one or more ERROR / MISSING nodes.
    pub has_parse_error: bool,
    /// Swift functions and inits: `(start_line, parameter list)` in `swift_args::SwiftSig`'s
    /// stored form, read from the whole declaration (stored signatures are cut at 180 chars).
    pub swift_params: Vec<(usize, Box<str>)>,
    /// `extension Work: Provider`: the extended type and a protocol that it gets there.
    pub extension_bases: Vec<(String, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkipReason {
    GrammarLoad,
    ParseFailed,
    /// Parsing or reading the file's syntax tree panicked.
    ParseCrashed,
    /// The parser needed far more steps than any normal file of this size (see `parse_step_limit`).
    ParseLimit,
    TooLarge,
    UnsupportedExtension,
    ReadError,
}

impl SkipReason {
    pub fn as_str(&self) -> &'static str {
        match self {
            SkipReason::GrammarLoad => "grammar_load",
            SkipReason::ParseFailed => "parse_failed",
            SkipReason::ParseCrashed => "parse_crashed",
            SkipReason::ParseLimit => "parse_limit",
            SkipReason::TooLarge => "too_large",
            SkipReason::UnsupportedExtension => "unsupported_extension",
            SkipReason::ReadError => "read_error",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SkippedSummary {
    pub total: usize,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub by_reason: BTreeMap<String, usize>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub by_language: BTreeMap<String, usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sample_paths: Vec<String>,
}

impl SkippedSummary {
    pub const MAX_SAMPLE_PATHS: usize = 5;

    pub fn record(&mut self, reason: SkipReason, language: Language, rel_path: Option<&str>) {
        self.total += 1;
        *self
            .by_reason
            .entry(reason.as_str().to_string())
            .or_insert(0) += 1;
        if language != Language::Unknown {
            *self
                .by_language
                .entry(language.as_str().to_string())
                .or_insert(0) += 1;
        }
        if let Some(p) = rel_path {
            if !p.is_empty() && reason != SkipReason::UnsupportedExtension {
                self.sample_paths.push(p.to_string());
            }
        }
    }

    pub fn add_unsupported(&mut self, count: usize, sample_paths: &[String]) {
        if count == 0 {
            return;
        }
        self.total += count;
        *self
            .by_reason
            .entry(SkipReason::UnsupportedExtension.as_str().to_string())
            .or_insert(0) += count;
        if self.sample_paths.is_empty() {
            for p in sample_paths.iter().take(Self::MAX_SAMPLE_PATHS) {
                self.sample_paths.push(p.clone());
            }
        }
    }

    pub fn finalize(&mut self) {
        self.sample_paths.sort();
        self.sample_paths.dedup();
        self.sample_paths.truncate(Self::MAX_SAMPLE_PATHS);
    }

    /// Count of skips excluding routine `unsupported_extension` files.
    pub fn unexpected_total(&self) -> usize {
        let unsupported = self
            .by_reason
            .get(SkipReason::UnsupportedExtension.as_str())
            .copied()
            .unwrap_or(0);
        self.total.saturating_sub(unsupported)
    }
}

/// Intern common static edge detail strings into `Cow::Borrowed` to eliminate hundreds of
/// thousands of duplicate heap `String` allocations when loading `edges` from SQLite (Phase 5.2).
#[inline]
pub fn intern_edge_detail(s: &str) -> Cow<'static, str> {
    match s {
        "" => Cow::Borrowed(""),
        "imported_symbol" => Cow::Borrowed("imported_symbol"),
        "same_file" => Cow::Borrowed("same_file"),
        "test_call" => Cow::Borrowed("test_call"),
        "ts_value_ref" => Cow::Borrowed("ts_value_ref"),
        "same_file_type_ref" => Cow::Borrowed("same_file_type_ref"),
        "imported_type_ref" => Cow::Borrowed("imported_type_ref"),
        "global_type_ref" => Cow::Borrowed("global_type_ref"),
        "test_import" => Cow::Borrowed("test_import"),
        "test_value_ref" => Cow::Borrowed("test_value_ref"),
        "test_type_ref" => Cow::Borrowed("test_type_ref"),
        "test_inherits" => Cow::Borrowed("test_inherits"),
        "test_property_read" => Cow::Borrowed("test_property_read"),
        "test_property_write" => Cow::Borrowed("test_property_write"),
        "test_static_class_ref" => Cow::Borrowed("test_static_class_ref"),
        "test_celery_task_call" => Cow::Borrowed("test_celery_task_call"),
        "local_fn" => Cow::Borrowed("local_fn"),
        "local_fn_ref" => Cow::Borrowed("local_fn_ref"),
        "escaping_fn" => Cow::Borrowed("escaping_fn"),
        crate::graph::NESTED_DEF => Cow::Borrowed(crate::graph::NESTED_DEF),
        crate::graph::OBJECT_ENTRY => Cow::Borrowed(crate::graph::OBJECT_ENTRY),
        "self_method" => Cow::Borrowed("self_method"),
        "self_attr" => Cow::Borrowed("self_attr"),
        "inherited_self_attr" => Cow::Borrowed("inherited_self_attr"),
        "inherited_self_method" => Cow::Borrowed("inherited_self_method"),
        "super_method" => Cow::Borrowed("super_method"),
        "subclass_method" => Cow::Borrowed("subclass_method"),
        "polymorphic_override" => Cow::Borrowed("polymorphic_override"),
        "typed_recv_scoped" => Cow::Borrowed("typed_recv_scoped"),
        "typed_recv_global" => Cow::Borrowed("typed_recv_global"),
        "typed_recv_inherited" => Cow::Borrowed("typed_recv_inherited"),
        "imported_file_method" => Cow::Borrowed("imported_file_method"),
        "imported_file_method_multi" => Cow::Borrowed("imported_file_method_multi"),
        "imported_type_method" => Cow::Borrowed("imported_type_method"),
        "imported_ns_barrel" => Cow::Borrowed("imported_ns_barrel"),
        "imported_ns_call" => Cow::Borrowed("imported_ns_call"),
        "unique_global" => Cow::Borrowed("unique_global"),
        "low_conf_global" => Cow::Borrowed("low_conf_global"),
        "php_function" => Cow::Borrowed("php_function"),
        "overload_ambiguous" => Cow::Borrowed("overload_ambiguous"),
        "one_of_constructors" => Cow::Borrowed("one_of_constructors"),
        "implicit_member" => Cow::Borrowed("implicit_member"),
        "static_class_ref" => Cow::Borrowed("static_class_ref"),
        "celery_task_call" => Cow::Borrowed("celery_task_call"),
        "py_property_self" => Cow::Borrowed("py_property_self"),
        "py_property_imported" => Cow::Borrowed("py_property_imported"),
        "py_property_typed" => Cow::Borrowed("py_property_typed"),
        "py_property_typed_inherited" => Cow::Borrowed("py_property_typed_inherited"),
        "py_property_unique_global" => Cow::Borrowed("py_property_unique_global"),
        "py_property_same_file" => Cow::Borrowed("py_property_same_file"),
        "git_cochange" => Cow::Borrowed("git_cochange"),
        "go_same_pkg_test" => Cow::Borrowed("go_same_pkg_test"),
        "go_pkg_test_import" => Cow::Borrowed("go_pkg_test_import"),
        "module" => Cow::Borrowed("module"),
        "import" => Cow::Borrowed("import"),
        "mod_decl:" => Cow::Borrowed("mod_decl:"),
        "reexport:" => Cow::Borrowed("reexport:"),
        "lazy_import:" => Cow::Borrowed("lazy_import:"),
        "barrel_resolved:" => Cow::Borrowed("barrel_resolved:"),
        "type_checking:" => Cow::Borrowed("type_checking:"),
        "type_only:" => Cow::Borrowed("type_only:"),
        other => Cow::Owned(other.to_string()),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphEdge {
    pub src_file_id: i64,
    pub dst_file_id: i64,
    pub src_symbol_id: Option<i64>,
    pub dst_symbol_id: Option<i64>,
    pub kind: EdgeKind,
    pub weight: f64,
    pub line: Option<usize>,
    pub detail: Cow<'static, str>,
}

impl GraphEdge {
    /// A call or reference to a symbol from outside every function.
    pub(crate) fn may_be_in_value(&self) -> bool {
        let of_code = matches!(self.kind, EdgeKind::Calls | EdgeKind::References | EdgeKind::TestOf);
        of_code && self.src_symbol_id.is_none() && self.dst_symbol_id.is_some() && self.line.is_some()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RankedSymbol {
    pub symbol: Symbol,
    pub structural_score: f64,
    pub relevance: f64,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImpactCaller {
    pub symbol: Option<Symbol>,
    pub file_path: String,
    pub line: usize,
    pub hop: usize,
    pub edge_kind: EdgeKind,
    pub edge_weight: f64,
    pub relevance: f64,
    pub call_path: String,
    /// Hop-1 caller linked only by name (`unique_global`, `low_conf_global`,
    /// `py_property_unique_global`): no import, receiver type or same-file scope backs it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub name_only: bool,
}

/// One function that uses the target, or the code of a file outside of functions.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CallerFunctionGroup {
    pub caller_qname: String,
    pub def_lines: Option<(usize, usize)>,
    pub call_lines: Vec<usize>,
    /// At least one of these call sites links to the target by name only (see `ImpactCaller::name_only`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub name_only: bool,
    /// The function is the target, or a function in it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub recursive: bool,
    /// Lines where this caller (a class) extends or implements the target: a subclass, not a
    /// call site, so it is listed apart from `call_lines`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inherit_lines: Vec<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CallerFileSummary {
    pub file_path: String,
    pub is_test: bool,
    pub groups: Vec<CallerFunctionGroup>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImpactDirection {
    Callers,
    Callees,
    Both,
}

impl ImpactDirection {
    pub fn from_str(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "callees" | "forward" | "out" => ImpactDirection::Callees,
            "both" | "bi" | "bidirectional" => ImpactDirection::Both,
            _ => ImpactDirection::Callers,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            ImpactDirection::Callers => "callers",
            ImpactDirection::Callees => "callees",
            ImpactDirection::Both => "both",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskLevel {
    High,
    Medium,
    Safe,
}

impl RiskLevel {
    pub fn as_str(&self) -> &'static str {
        match self {
            RiskLevel::High => "HIGH",
            RiskLevel::Medium => "MEDIUM",
            RiskLevel::Safe => "SAFE",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RiskTriageItem {
    pub file_path: String,
    pub caller_qname: String,
    pub line: usize,
    pub level: RiskLevel,
    pub score: f64,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnresolvedVerdict {
    pub file_path: String,
    pub line: usize,
    pub likely_match: bool,
    pub score: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImpactReport {
    pub target: Symbol,
    /// `exact`: these are the callers. `complete`: none is missing, but some are guesses. `partial`: some may be missing.
    /// `semantic-verified`: a classifier found that the open calls are of other symbols.
    pub coverage: String,
    /// Why coverage is `partial` when no listed site explains it (an operator target, or calls in
    /// a file the index skipped).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub coverage_note: String,
    /// Distinct hop-1 callers (caller symbol, or file for module-level code) linked only by name.
    /// With any such caller `coverage` is not `exact`.
    #[serde(default)]
    pub name_only_callers: usize,
    pub unresolved_same_name: Vec<(String, Vec<usize>)>,
    #[serde(default)]
    pub unresolved_verdicts: Vec<UnresolvedVerdict>,
    #[serde(default)]
    pub risk_triage: Vec<RiskTriageItem>,
    pub related_types: Vec<Symbol>,
    pub other_matches: Vec<Symbol>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub other_match_counts: Vec<(usize, usize)>,
    /// How many further symbols of the name each file has.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub more_matches: Vec<(String, usize)>,
    pub hop1_callers: Vec<ImpactCaller>,
    /// The places outside of tests that use the target, as many as `call_lines` in `all_hop1_files`.
    pub prod_hop1_count: usize,
    /// The same for tests.
    pub test_hop1_count: usize,
    /// The places outside of tests that extend or implement the target: `inherit_lines` in `all_hop1_files`.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub prod_subclasses: usize,
    /// How many were left out of `hop1_callers`. `all_hop1_files` has them.
    pub hop1_truncated: usize,
    /// Complete deduplicated index of EVERY direct Hop-1 caller file grouped by enclosing function
    /// and its definition line range (populated before hub truncation).
    pub all_hop1_files: Vec<CallerFileSummary>,
    pub hop2_callers: Vec<ImpactCaller>,
    pub hop2_truncated: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub constant_users: Vec<ConstantUsers>,
    pub hop3_callers: Vec<ImpactCaller>,
    pub deeper_count: usize,
    /// Compact 1-line Hop-4 production entry-point paths when the Hop-4 frontier is small (`1..=10`).
    pub deeper_entry_points: Vec<String>,
    pub forward_deps: Vec<Symbol>,
    /// Multi-hop production forward call chains (Hop 1..depth via `sym_out`) for `--direction callees|both`.
    pub forward_chains: Vec<String>,
    /// Direct (Hop 1) callees in `forward_chains`, which has a chain for each line that calls one.
    #[serde(default)]
    pub forward_hop1: usize,
    /// Direct callees that are test code, left out of `forward_chains`.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub forward_tests_left_out: usize,
    /// The function that the callees are those of, when the asked line starts one in the target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub callees_of: Option<InnerFunction>,
    pub tests: Vec<Symbol>,
    pub cochange_files: Vec<(String, f64)>,
    /// None: the later steps have all callers outside of tests. Those in tests are followed with `--full` only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cut_steps: Option<CutSteps>,
    /// `--full`: callers in tests were followed like the others, and nothing is cut.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub full: bool,
}

/// The later steps of an `impact` answer are about `followed` of the functions that use the target, and have the first few
/// callers of each.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CutSteps {
    pub followed: usize,
    pub callers: usize,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// A function in another one that is no symbol of its own: `handler` in `app.get({ handler: () => 1 })`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InnerFunction {
    pub name: String,
    pub start_line: usize,
    pub end_line: usize,
}

/// The files that import a constant whose value calls the `impact` target. What they do with it is
/// no call of the target, but it depends on it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConstantUsers {
    pub constant: String,
    pub file_path: String,
    pub line: usize,
    pub prod_files: Vec<String>,
    pub test_files: Vec<String>,
}

impl ImpactReport {
    /// No caller is linked, and the index cannot say that there is none.
    pub fn callers_unknown(&self) -> bool {
        self.coverage == "partial" && self.all_hop1_files.is_empty() && self.hop1_truncated == 0
    }

    /// Only tests use the target.
    pub fn is_test_only(&self) -> bool {
        self.test_hop1_count > 0 && self.prod_hop1_count + self.prod_subclasses == 0
    }
}

/// Reverse searches for `::` and literal trims without the Two-Way searcher that a `&str`
/// pattern builds on every call (Jellyfin: 376M instructions in `StrSearcher::new` alone).
pub(crate) trait StrCc {
    fn rsplit_once_cc(&self) -> Option<(&str, &str)>;
    fn rsplit_cc(&self) -> RSplitCc<'_>;
    fn trim_start_lit(&self, p: &str) -> &str;
    fn trim_end_lit(&self, p: &str) -> &str;
}
pub(crate) struct RSplitCc<'a>(Option<&'a str>);
#[inline]
fn rfind_cc(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let mut i = b.len();
    while i >= 2 {
        if b[i - 2] != b':' {
            i -= 2;
        } else if b[i - 1] == b':' {
            return Some(i - 2);
        } else {
            i -= 1;
        }
    }
    None
}
impl<'a> Iterator for RSplitCc<'a> {
    type Item = &'a str;
    #[inline]
    fn next(&mut self) -> Option<&'a str> {
        let s = self.0?;
        match rfind_cc(s) {
            Some(i) => {
                self.0 = Some(&s[..i]);
                Some(&s[i + 2..])
            }
            None => self.0.take(),
        }
    }
}
impl StrCc for str {
    #[inline]
    fn rsplit_once_cc(&self) -> Option<(&str, &str)> {
        rfind_cc(self).map(|i| (&self[..i], &self[i + 2..]))
    }
    #[inline]
    fn rsplit_cc(&self) -> RSplitCc<'_> {
        RSplitCc(Some(self))
    }
    #[inline]
    fn trim_start_lit(&self, p: &str) -> &str {
        let mut s = self;
        if p.is_empty() {
            return s;
        }
        while let Some(r) = s.strip_prefix(p) {
            s = r;
        }
        s
    }
    #[inline]
    fn trim_end_lit(&self, p: &str) -> &str {
        let mut s = self;
        if p.is_empty() {
            return s;
        }
        while let Some(r) = s.strip_suffix(p) {
            s = r;
        }
        s
    }
}
