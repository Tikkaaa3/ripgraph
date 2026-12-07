use serde::{Deserialize, Serialize};

/// Returns true when a symbol signature carries a nested TS/TSX/JS function marker
/// (`@nested ` for strictly local closures, `@escaping ` for closures returned by their owner).
#[inline]
pub fn is_nested_sig(sig: &str) -> bool {
    sig.starts_with("@nested ") || sig.starts_with("@escaping ")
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
    PowerShell,
    Shell,
    Sql,
    Markdown,
    Unknown,
}

impl Language {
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
            "ps1" | "psm1" => Language::PowerShell,
            "sh" | "bash" | "zsh" => Language::Shell,
            "sql" => Language::Sql,
            "md" | "mdx" => Language::Markdown,
            _ => Language::Unknown,
        }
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
}

impl SymbolKind {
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
}

#[derive(Debug, Clone)]
pub struct ParsedFile {
    pub rel_path: String,
    pub language: Language,
    pub hash: String,
    pub mtime: i64,
    pub line_count: usize,
    pub is_test: bool,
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
    pub detail: String,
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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CallerFunctionGroup {
    pub caller_qname: String,
    pub def_lines: Option<(usize, usize)>,
    pub call_lines: Vec<usize>,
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
    pub coverage: String,
    pub unresolved_same_name: Vec<(String, Vec<usize>)>,
    #[serde(default)]
    pub unresolved_verdicts: Vec<UnresolvedVerdict>,
    #[serde(default)]
    pub risk_triage: Vec<RiskTriageItem>,
    pub related_types: Vec<Symbol>,
    pub other_matches: Vec<Symbol>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub other_match_counts: Vec<(usize, usize)>,
    pub hop1_callers: Vec<ImpactCaller>,
    pub prod_hop1_count: usize,
    pub test_hop1_count: usize,
    pub hop1_truncated: usize,
    /// Complete deduplicated index of EVERY direct Hop-1 caller file grouped by enclosing function
    /// and its definition line range (populated before hub truncation).
    pub all_hop1_files: Vec<CallerFileSummary>,
    pub hop2_callers: Vec<ImpactCaller>,
    pub hop2_truncated: usize,
    pub hop3_callers: Vec<ImpactCaller>,
    pub deeper_count: usize,
    /// Compact 1-line Hop-4 production entry-point paths when the Hop-4 frontier is small (`1..=10`).
    pub deeper_entry_points: Vec<String>,
    pub forward_deps: Vec<Symbol>,
    /// Multi-hop production forward call chains (Hop 1..depth via `sym_out`) for `--direction callees|both`.
    pub forward_chains: Vec<String>,
    pub tests: Vec<Symbol>,
    pub cochange_files: Vec<(String, f64)>,
}
