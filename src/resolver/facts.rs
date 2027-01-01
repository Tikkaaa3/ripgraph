//! What the resolver knows about each language and its standard library.

use super::*;

/// Names that say nothing about what a call means in any language, because so many types share them:
/// collections, streams, output, the life cycle of objects, and the names of parameters that are
/// called (`handler(event)`).
const COMMON_NAMES: &[&str] = &[
    "new", "get", "set", "print", "log", "info", "warn", "error", "debug", "format", "clone",
    "take", "reverse", "flatten", "fold", "any", "all", "position", "count", "first", "last",
    "skip", "chain", "rev", "len", "push", "pop", "insert", "remove", "contains", "map", "filter",
    "reduce", "find", "split", "join", "trim", "replace", "next", "close", "open", "read", "write",
    "send", "run", "start", "stop", "init", "parse", "keys", "values", "slice", "append", "extend",
    "update", "clear", "copy", "sort", "min", "max", "sum", "abs", "function", "func", "callback",
    "handler", "action", "view", "klass", "factory", "wrapper", "inner", "target", "middleware",
    "task", "method", "predicate", "resolver", "flush", "encode", "decode", "value",
];

/// The same for one language: names from its own standard library, or from the test tools that
/// almost every project in it uses. A name belongs to a language only if that library has it, so a
/// name added here for one language cannot hide the links of another.
const C_NAMES: &[&str] = &[
    "assert", "bool", "bytes", "compare", "delete", "duration", "equal", "err", "exists",
    "extension", "fprintf", "index", "int", "float", "list", "lock", "mkdir", "none", "printf",
    "println", "range", "reset", "search", "seek", "some", "sprintf", "str", "string", "swap",
    "truncate", "try_lock", "tuple", "type", "unlink", "unlock", "wait", "zip", "as_bytes",
    "file_name",
];
const CSHARP_NAMES: &[&str] = &[
    "Assert", "Collect", "Compare", "Concat", "Default", "Delete", "Exists", "Index", "Lines",
    "List", "Lock", "Match", "Peek", "Range", "Reset", "Seek", "String", "ToString", "Trace",
    "Truncate", "Tuple", "Type", "Wait", "Warning", "Zip",
];
/// In lower case, as the rules compare them (`HasPrefix`).
const GO_NAMES: &[&str] = &[
    "lock", "unlock", "rlock", "runlock", "string", "reset", "wait", "done", "deadline", "equal",
    "compare", "delete", "index", "duration", "bytes", "cap", "less", "swap", "hasprefix",
    "hassuffix", "marshaljson", "unmarshaljson", "marshalyaml", "unmarshalyaml", "marshaltext",
    "unmarshaltext", "sprintf", "printf", "errorf", "fprintf", "bool", "collect", "compile",
    "default", "err", "lines", "list", "match", "panic", "println", "range", "search", "seek",
    "truncate", "type", "unwrap",
];
const JAVA_NAMES: &[&str] = &[
    "size", "length", "isEmpty", "hashCode", "equals", "toString", "getClass", "notify",
    "notifyAll", "wait", "compareTo", "iterator", "containsKey", "containsValue", "keySet",
    "entrySet", "charAt", "substring", "indexOf", "lastIndexOf", "assert", "chars", "collect",
    "compare", "compile", "concat", "delete", "endsWith", "exists", "forEach", "isDirectory",
    "isFile", "isInstance", "lines", "list", "lock", "mkdir", "peek", "printf", "println", "range",
    "reset", "seek", "startsWith", "strip", "swap", "trace", "unlock", "valueOf", "warning", "zip",
];
const JAVASCRIPT_NAMES: &[&str] = &[
    "isFile", "isDirectory", "existsSync", "readFileSync", "writeFileSync", "statSync", "forEach",
    "toString", "valueOf", "require", "entries", "concat", "String", "assert", "default", "delete",
    "done", "endsWith", "err", "exists", "expect", "from", "match", "mkdir", "ok", "search", "some",
    "startsWith", "super", "trace", "truncate", "type", "unlink", "then", "catch", "finally",
];
/// Besides Java's, whose objects Kotlin code uses.
const KOTLIN_NAMES: &[&str] = &[
    "default", "expect", "extension", "parent", "require", "super", "type",
];
const PHP_NAMES: &[&str] = &[
    "assert", "fprintf", "is_callable", "is_dir", "is_file", "mkdir", "printf", "range", "reset",
    "sprintf", "unlink",
];
const PYTHON_NAMES: &[&str] = &[
    "str", "int", "float", "bool", "list", "dict", "tuple", "range", "enumerate", "zip",
    "isinstance", "issubclass", "callable", "hasattr", "getattr", "setattr", "super", "type",
    "upper", "lower", "strip", "lstrip", "rstrip", "startswith", "endswith", "seek", "tell",
    "items", "setdefault", "warning", "exception", "critical", "match", "search", "compile",
    "loads", "dumps", "exists", "unlink", "mkdir", "Lock", "bytes", "collect", "concat", "default",
    "done", "drain", "expect", "index", "is_dir", "is_file", "iter", "lines", "parent", "peek",
    "trace", "truncate", "wait",
];
const RUBY_NAMES: &[&str] = &[
    "String", "assert", "bytes", "chars", "collect", "compile", "concat", "default", "delete",
    "display", "entries", "expect", "flat_map", "index", "lines", "lock", "lstrip", "match",
    "mkdir", "none", "peek", "printf", "range", "require", "rstrip", "seek", "sort_by", "sprintf",
    "strip", "super", "tell", "trace", "truncate", "try_lock", "type", "unlink", "unlock", "wait",
    "warning", "zip",
];
const RUST_NAMES: &[&str] = &[
    "default", "from", "into", "unwrap", "unwrap_or", "unwrap_or_else", "unwrap_or_default",
    "expect", "ok", "ok_or", "ok_or_else", "err", "map_err", "and_then", "or_else", "some", "none",
    "is_some", "is_none", "is_ok", "is_err", "is_file", "is_dir", "exists", "metadata",
    "canonicalize", "parent", "file_name", "extension", "with_extension", "to_path_buf", "as_path",
    "as_str", "as_bytes", "as_ref", "as_mut", "as_deref", "starts_with", "ends_with", "trim_start",
    "trim_end", "strip_prefix", "strip_suffix", "to_owned", "to_vec", "to_lowercase",
    "to_uppercase", "to_ascii_lowercase", "to_ascii_uppercase", "push_str", "lock", "try_lock",
    "borrow", "borrow_mut", "retain", "drain", "dedup", "sort_by", "sort_unstable", "truncate",
    "chars", "bytes", "lines", "chunks", "windows", "copied", "cloned", "flat_map", "nth", "peek",
    "read_to_string", "create_dir_all", "remove_file", "remove_dir_all", "display", "into_bytes",
    "is_empty", "iter", "into_iter", "collect", "to_string", "println", "eprintln", "trace",
    "assert", "assert_eq", "panic", "concat", "enumerate", "range", "seek", "str", "swap", "type",
    "unlock", "wait", "zip", "new", "try_from", "try_into", "fmt", "drop", "eq", "ne", "cmp",
    "partial_cmp", "hash", "deref", "deref_mut", "poll",
];
const SWIFT_NAMES: &[&str] = &[
    "assert", "bool", "chunks", "compare", "default", "forEach", "hasPrefix", "hasSuffix", "hash",
    "index", "lines", "lock", "match", "none", "range", "seek", "some", "super", "swap", "type",
    "unlock", "wait", "zip",
];

/// The names that no rule by name follows in a language.
pub(super) fn common_names(language: Language) -> HashSet<&'static str> {
    let own: &[&[&str]] = match language {
        Language::C | Language::Cpp => &[C_NAMES],
        Language::CSharp => &[CSHARP_NAMES],
        Language::Go => &[GO_NAMES],
        Language::Java => &[JAVA_NAMES],
        Language::JavaScript | Language::TypeScript | Language::Tsx => &[JAVASCRIPT_NAMES],
        Language::Kotlin => &[JAVA_NAMES, KOTLIN_NAMES],
        Language::Php => &[PHP_NAMES],
        Language::Python => &[PYTHON_NAMES],
        Language::Ruby => &[RUBY_NAMES],
        Language::Rust => &[RUST_NAMES],
        Language::Swift => &[SWIFT_NAMES],
        _ => &[],
    };
    COMMON_NAMES.iter().chain(own.iter().copied().flatten()).copied().collect()
}

/// Whether methods of one name in one class are told apart by the number of arguments.
/// C++ library classes whose `->` gives the value they hold.
pub(crate) fn is_cpp_pointer_class(name: &str) -> bool {
    matches!(
        name,
        "shared_ptr" | "unique_ptr" | "weak_ptr" | "optional" | "scoped_ptr" | "intrusive_ptr" | "not_null"
    )
}

/// The members those classes have themselves (`ptr.reset()`).
pub(super) fn is_cpp_pointer_member(name: &str) -> bool {
    matches!(
        name,
        "get" | "reset" | "release" | "swap" | "use_count" | "lock" | "expired" | "owner_before"
            | "get_deleter" | "has_value" | "value" | "value_or" | "emplace" | "and_then" | "transform"
            | "or_else"
    )
}

pub(super) fn picks_by_arg_count(language: Language) -> bool {
    matches!(language, Language::CSharp | Language::Cpp | Language::Java | Language::Kotlin)
}

/// Whether a type can have several functions of one name that each take a call. In Rust they are those of its traits.
pub(super) fn has_overloads(language: Language) -> bool {
    picks_by_arg_count(language) || matches!(language, Language::Swift | Language::Rust)
}

/// Whether the members of one type can be in several files: `impl` blocks, extensions, partial and
/// reopened classes, a header with its source file.
pub(super) fn type_spans_files(language: Language) -> bool {
    matches!(
        language,
        Language::CSharp
            | Language::Cpp
            | Language::Go
            | Language::Kotlin
            | Language::Ruby
            | Language::Rust
            | Language::Swift
    )
}

/// Whether two source files can directly invoke each other's symbols via call resolution.
/// Prevents JS/TS `.mjs` scripts from falsely linking to Rust `.rs` symbols via `unique_global`.
pub(super) fn languages_compatible(a: Language, b: Language) -> bool {
    a.can_call(b)
}

/// Whether a type name that nothing in the repo has is a library's type. `from_receiver`: the name
/// is the receiver's own text (`Files.copy(..)`), not a declared type.
pub(super) fn names_library_type(language: Language, name: &str, from_receiver: bool) -> bool {
    // A type parameter: `T`, `K2`, `TModel`.
    let name = name.strip_suffix(crate::rust_types::BOUND).unwrap_or(name);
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
