//! What the resolver knows about each language and its standard library.

use super::*;

pub(super) const JAVA_FALLBACK_CALLS: &[&str] = &[
    "size",
    "length",
    "isEmpty",
    "hashCode",
    "equals",
    "toString",
    "getClass",
    "notify",
    "notifyAll",
    "wait",
    "compareTo",
    "clear",
    "iterator",
    "containsKey",
    "containsValue",
    "keySet",
    "entrySet",
    "charAt",
    "substring",
    "indexOf",
    "lastIndexOf",
];

pub(super) const IGNORED_FALLBACK_CALLS: &[&str] = &[
    "new",
    "default",
    "get",
    "set",
    "print",
    "log",
    "info",
    "warn",
    "error",
    "debug",
    "format",
    "clone",
    "from",
    "into",
    "unwrap",
    "unwrap_or",
    "unwrap_or_else",
    "unwrap_or_default",
    "expect",
    "ok",
    "ok_or",
    "ok_or_else",
    "err",
    "map_err",
    "and_then",
    "or_else",
    "some",
    "none",
    "is_some",
    "is_none",
    "is_ok",
    "is_err",
    "is_file",
    "is_dir",
    "exists",
    "metadata",
    "canonicalize",
    "parent",
    "file_name",
    "extension",
    "with_extension",
    "to_path_buf",
    "as_path",
    "as_str",
    "as_bytes",
    "as_ref",
    "as_mut",
    "as_deref",
    "starts_with",
    "ends_with",
    "trim_start",
    "trim_end",
    "strip_prefix",
    "strip_suffix",
    "to_owned",
    "to_vec",
    "to_lowercase",
    "to_uppercase",
    "to_ascii_lowercase",
    "to_ascii_uppercase",
    "push_str",
    "take",
    "swap",
    "lock",
    "try_lock",
    "borrow",
    "borrow_mut",
    "retain",
    "drain",
    "dedup",
    "sort_by",
    "sort_unstable",
    "truncate",
    "reverse",
    "chars",
    "bytes",
    "lines",
    "chunks",
    "windows",
    "copied",
    "cloned",
    "flatten",
    "flat_map",
    "fold",
    "any",
    "all",
    "position",
    "count",
    "first",
    "last",
    "nth",
    "skip",
    "chain",
    "rev",
    "peek",
    "read_to_string",
    "create_dir_all",
    "remove_file",
    "remove_dir_all",
    "flush",
    "display",
    "into_bytes",
    "isFile",
    "isDirectory",
    "existsSync",
    "readFileSync",
    "writeFileSync",
    "statSync",
    "len",
    "is_empty",
    "push",
    "pop",
    "get",
    "set",
    "insert",
    "remove",
    "contains",
    "iter",
    "into_iter",
    "collect",
    "map",
    "filter",
    "forEach",
    "reduce",
    "find",
    "split",
    "join",
    "trim",
    "replace",
    "to_string",
    "toString",
    "valueOf",
    "format",
    "print",
    "println",
    "eprintln",
    "log",
    "info",
    "warn",
    "error",
    "debug",
    "trace",
    "assert",
    "assert_eq",
    "panic",
    "require",
    "next",
    "close",
    "open",
    "read",
    "write",
    "send",
    "run",
    "start",
    "stop",
    "init",
    "parse",
    "keys",
    "values",
    "entries",
    "slice",
    "concat",
    "append",
    "extend",
    "update",
    "clear",
    "copy",
    "sort",
    "min",
    "max",
    "sum",
    "abs",
    "str",
    "int",
    "float",
    "bool",
    "list",
    "dict",
    "tuple",
    "range",
    "enumerate",
    "zip",
    "isinstance",
    "issubclass",
    "callable",
    "hasattr",
    "getattr",
    "setattr",
    "super",
    "type",
    // Common callback / parameter identifiers that must NEVER trigger global name fallback
    // (prevents parameter calls like `def lazy_model_operation(self, function): function(...)`
    // from linking to unrelated global symbols with the same name).
    "function",
    "func",
    "callback",
    "handler",
    "action",
    "view",
    "klass",
    "factory",
    "wrapper",
    "inner",
    "target",
    "middleware",
    "task",
    "method",
    "predicate",
    "resolver",
    // Common Python stdlib/builtin string, file, logging, regex, json, path methods
    "upper",
    "lower",
    "strip",
    "lstrip",
    "rstrip",
    "startswith",
    "endswith",
    "encode",
    "decode",
    "seek",
    "tell",
    "flush",
    "items",
    "setdefault",
    "warning",
    "exception",
    "critical",
    "match",
    "search",
    "compile",
    "loads",
    "dumps",
    "exists",
    "unlink",
    "mkdir",
    // Common Go stdlib/sync/io/fmt/error interface methods (compared case-insensitively on fallback)
    "lock",
    "unlock",
    "rlock",
    "runlock",
    "string",
    "reset",
    "wait",
    "done",
    "deadline",
    "value",
    "equal",
    "compare",
    "delete",
    "index",
    "duration",
    "bytes",
    "cap",
    "less",
    "swap",
    "hasprefix",
    "hassuffix",
    "marshaljson",
    "unmarshaljson",
    "marshalyaml",
    "unmarshalyaml",
    "marshaltext",
    "unmarshaltext",
    "sprintf",
    "printf",
    "errorf",
    "fprintf",
];

/// Whether two source files can directly invoke each other's symbols via call resolution.
/// Prevents JS/TS `.mjs` scripts from falsely linking to Rust `.rs` symbols via `unique_global`.
pub(super) fn languages_compatible(a: Language, b: Language) -> bool {
    a.can_call(b)
}

/// Whether a type name that nothing in the repo has is a library's type. `from_receiver`: the name
/// is the receiver's own text (`Files.copy(..)`), not a declared type.
pub(super) fn names_library_type(language: Language, name: &str, from_receiver: bool) -> bool {
    // A type parameter: `T`, `K2`, `TModel`.
    let mut chars = name.chars();
    let parameter = (name.len() <= 2 && name.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()))
        || (chars.next() == Some('T')
            && chars.next().is_some_and(|c| c.is_ascii_uppercase())
            && chars.next().is_some_and(|c| c.is_ascii_lowercase()));
    if parameter {
        return false;
    }
    match language {
        // Template parameters, macros and `using` names are not indexed.
        Language::C | Language::Cpp => false,
        // An exported field or a call result (`resp.Body`): packages are lower case.
        Language::Go => !from_receiver,
        // A constant (`LOGGER`, `MIME_TYPES`). Some libraries of the other languages have types in
        // capitals (`JSON`).
        Language::Kotlin | Language::Java | Language::Rust | Language::Swift | Language::CSharp => {
            !from_receiver || name.bytes().any(|b| b.is_ascii_lowercase())
        }
        _ => !from_receiver || !name.contains('_') || name.bytes().any(|b| b.is_ascii_lowercase()),
    }
}

/// The Swift library type `ty` is `owner` or conforms to the standard library protocol `owner`
/// (a fixed table of standard library facts; other library types match only themselves).
pub(super) fn swift_stdlib_conforms(ty: &str, owner: &str) -> bool {
    if ty == owner {
        return true;
    }
    const SEQ: &[&str] = &["Sequence", "Collection"];
    const ARRAY: &[&str] = &[
        "Sequence",
        "Collection",
        "BidirectionalCollection",
        "RandomAccessCollection",
        "MutableCollection",
        "RangeReplaceableCollection",
    ];
    const STRING: &[&str] = &[
        "Sequence",
        "Collection",
        "BidirectionalCollection",
        "RangeReplaceableCollection",
        "StringProtocol",
    ];
    let protocols: &[&str] = match ty {
        "Array" | "ContiguousArray" | "ArraySlice" => ARRAY,
        "String" | "Substring" => STRING,
        "Set" => &["Sequence", "Collection", "SetAlgebra"],
        "Dictionary" => SEQ,
        _ => &[],
    };
    protocols.contains(&owner)
}

pub(super) fn is_python_stdlib_top_module(name: &str) -> bool {
    matches!(
        name,
        "abc"
            | "argparse"
            | "array"
            | "ast"
            | "asyncio"
            | "base64"
            | "bisect"
            | "builtins"
            | "calendar"
            | "cmath"
            | "codecs"
            | "collections"
            | "concurrent"
            | "configparser"
            | "contextlib"
            | "contextvars"
            | "copy"
            | "csv"
            | "ctypes"
            | "dataclasses"
            | "datetime"
            | "decimal"
            | "difflib"
            | "dis"
            | "doctest"
            | "email"
            | "enum"
            | "errno"
            | "fnmatch"
            | "fractions"
            | "functools"
            | "gc"
            | "glob"
            | "gzip"
            | "hashlib"
            | "heapq"
            | "hmac"
            | "html"
            | "http"
            | "importlib"
            | "inspect"
            | "io"
            | "ipaddress"
            | "itertools"
            | "json"
            | "linecache"
            | "locale"
            | "logging"
            | "math"
            | "mimetypes"
            | "multiprocessing"
            | "numbers"
            | "operator"
            | "os"
            | "pathlib"
            | "pdb"
            | "pickle"
            | "pkgutil"
            | "platform"
            | "pprint"
            | "queue"
            | "random"
            | "re"
            | "reprlib"
            | "runpy"
            | "sched"
            | "secrets"
            | "selectors"
            | "shlex"
            | "shutil"
            | "signal"
            | "site"
            | "socket"
            | "sqlite3"
            | "ssl"
            | "stat"
            | "statistics"
            | "string"
            | "struct"
            | "subprocess"
            | "sys"
            | "tarfile"
            | "tempfile"
            | "textwrap"
            | "threading"
            | "time"
            | "timeit"
            | "tokenize"
            | "tomllib"
            | "traceback"
            | "types"
            | "typing"
            | "unittest"
            | "urllib"
            | "uuid"
            | "warnings"
            | "weakref"
            | "xml"
            | "zipfile"
            | "zlib"
            | "zoneinfo"
    )
}
