//! From the text of an import to the file it names, and what a path says about its module.

use super::*;

/// Extract the top-level crate root prefix (`crates/<name>/`) for a Rust file path when present.
pub(super) fn rust_crate_prefix(path: &str) -> Option<&str> {
    if let Some(rest) = path.strip_prefix("crates/") {
        if let Some((crate_dir, _)) = rest.split_once('/') {
            return Some(&path[.."crates/".len() + crate_dir.len()]);
        }
    }
    None
}

pub(super) fn normalize_rel_path(path: &str) -> String {
    let replaced = path.replace('\\', "/");
    let mut parts: Vec<&str> = Vec::new();
    for seg in replaced.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

// Keep the package root in the key because monorepos often repeat target names.
pub(crate) fn swift_target(path: &str) -> (&str, bool, &str) {
    for (dir, test) in [("Sources/", false), ("Tests/", true)] {
        // The last whole `Sources/` / `Tests/` path segment: a test target's own name ends in
        // `Tests` (`Tests/SBOMModelTests/SPMFixtures/A.swift` is in target `SBOMModelTests`).
        let at = path
            .match_indices(dir)
            .map(|(i, _)| i)
            .filter(|&i| i == 0 || path.as_bytes()[i - 1] == b'/')
            .last();
        if let Some(i) = at {
            let (root, rest) = (&path[..i], &path[i + dir.len()..]);
            if let Some((target, _)) = rest.split_once('/') {
                return (root, test, target);
            }
        }
    }
    (parent_dir(path), false, "")
}

/// The package part of a Java source path: the directories below the last source-root segment
/// (`java`, `src`, `test`, `tests`, `main`), so `src/test/java/p/A.java` and
/// `src/main/java/p/B.java` share `p`. Without such a segment, the parent directory.
pub(crate) fn java_package_dir(rel_path: &str) -> &str {
    let dir = parent_dir(rel_path);
    let mut start = 0usize;
    let mut pos = 0usize;
    for seg in dir.split('/') {
        let next = pos + seg.len() + 1;
        if matches!(seg, "java" | "src" | "test" | "tests" | "main") {
            start = next.min(dir.len());
        }
        pos = next;
    }
    &dir[start..]
}

/// Among candidates that are copies of one file in several source trees (`guava/src/x/A.java`,
/// `android/guava/src/x/A.java`), keep the copy that shares the most leading directories with
/// the caller. When the caller is equally close to each (`guava-tests/..`), a Java class is the
/// main tree's, the one with the shortest path; in other languages both stay.
pub(super) fn prefer_caller_tree<T>(cands: &mut Vec<T>, caller_path: &str, paths: &[&str]) {
    if cands.len() < 2 || paths.len() != cands.len() {
        return;
    }
    let mut keep = vec![true; paths.len()];
    if paths.len() <= 8 {
        keep_nearest_copies(caller_path, paths, &(0..paths.len()).collect::<Vec<_>>(), &mut keep);
    } else {
        // Copies have the same file name.
        let mut by_name: HashMap<&str, Vec<usize>> = HashMap::default();
        for (i, path) in paths.iter().enumerate() {
            by_name.entry(path.rsplit_once('/').map_or(*path, |(_, name)| name)).or_default().push(i);
        }
        for same in by_name.values().filter(|same| same.len() > 1) {
            keep_nearest_copies(caller_path, paths, same, &mut keep);
        }
    }
    let mut k = keep.iter();
    cands.retain(|_| *k.next().unwrap_or(&true));
}

/// `prefer_caller_tree` for the paths with these numbers.
fn keep_nearest_copies(caller_path: &str, all: &[&str], numbers: &[usize], keep: &mut [bool]) {
    let paths: Vec<&str> = numbers.iter().map(|&i| all[i]).collect();
    // `a` ends with `/{b}`, tested without building the string (this runs for every pair).
    let under = |a: &str, b: &str| {
        a.len() > b.len() && a.ends_with(b) && a.as_bytes()[a.len() - b.len() - 1] == b'/'
    };
    // Java: the file name, directory and package of each path.
    let java: Vec<Option<(&str, &str, &str)>> = paths
        .iter()
        .map(|p| {
            p.ends_with(".java").then(|| {
                let (dir, base) = p.rsplit_once('/').unwrap_or(("", p));
                (base, dir, java_package_dir(p))
            })
        })
        .collect();
    let copies = |i: usize, j: usize| match (java[i], java[j]) {
        (Some((base, dir, pkg)), Some((base2, dir2, pkg2))) => {
            // `guava-gwt/src-super/x/super/x/A.java` has no source root: its directory only ends
            // with the package.
            let in_pkg = |dir: &str, pkg: &str| !pkg.is_empty() && (dir == pkg || under(dir, pkg));
            base == base2 && paths[i] != paths[j] && (in_pkg(dir, pkg2) || in_pkg(dir2, pkg))
        }
        _ => under(paths[i], paths[j]) || under(paths[j], paths[i]),
    };
    let depth: Vec<usize> = paths
        .iter()
        .map(|p| crate::graph::shared_dir_prefix_depth(caller_path, p))
        .collect();
    let better = |j: usize, i: usize| {
        depth[j] > depth[i] || (depth[j] == depth[i] && java[i].is_some() && paths[j].len() < paths[i].len())
    };
    for (i, &number) in numbers.iter().enumerate() {
        keep[number] = !(0..paths.len()).any(|j| better(j, i) && copies(i, j));
    }
}

/// The platforms that a Kotlin source set is built for, one bit each: JVM and Android 1, JS 2, Wasm in
/// a browser 4, Wasm elsewhere 8, Linux 16, Apple 32, Windows 64, Android native 128. None for a name
/// that says nothing about it.
fn kotlin_platforms_of_set(set: &str) -> Option<u8> {
    const NATIVE: u8 = 16 | 32 | 64 | 128;
    let starts = |names: &[&str]| names.iter().any(|name| set.starts_with(name));
    Some(match set {
        "common" => u8::MAX,
        "js" => 2,
        "wasmJs" => 4,
        "wasmWasi" => 8,
        "wasm" => 4 | 8,
        "web" => 2 | 4,
        "jsAndWasmShared" => 2 | 4 | 8,
        "native" | "posix" => NATIVE,
        "nix" => 16 | 32 | 128,
        "unix" => 16 | 32,
        _ => match (set.strip_prefix("non"), set.split_once("And")) {
            (Some(other), _) => !kotlin_platforms_of_set(&lower_first(other))?,
            (_, Some((a, b))) => kotlin_platforms_of_set(a)? | kotlin_platforms_of_set(&lower_first(b))?,
            _ if starts(&["androidNative"]) => 128,
            _ if starts(&["jvm", "android"]) => 1,
            _ if starts(&["linux"]) => 16,
            _ if starts(&["darwin", "apple", "ios", "macos", "tvos", "watchos"]) => 32,
            _ if starts(&["mingw", "windows"]) => 64,
            // `desktop` too: Compose means the JVM by it, others Linux, macOS and Windows.
            _ => return None,
        },
    })
}

fn lower_first(name: &str) -> String {
    let mut chars = name.chars();
    chars.next().map_or(String::new(), |first| first.to_lowercase().chain(chars).collect())
}

/// The platforms that a Kotlin file is built for (`kotlin_platforms_of_set`), when its path says so.
pub(super) fn kotlin_platforms(path: &str) -> Option<u8> {
    kotlin_source_set(path).map(|(platforms, _)| platforms)
}

/// The directory of the module of a Kotlin file: the one with the source sets.
pub(super) fn kotlin_module(path: &str) -> &str {
    let sources = kotlin_source_set(path).map(|(_, at)| at).or_else(|| path.find("src/"));
    path[..sources.unwrap_or(0)].trim_end_matches('/').trim_end_matches("/src")
}

/// The platforms of the source set of a Kotlin file, and where its name is in the path.
fn kotlin_source_set(path: &str) -> Option<(u8, usize)> {
    let mut at = 0;
    // `<set>/src`, `<set>/test` (ktor layout) or `src/<set>Main` (Gradle default).
    while let Some((seg, rest)) = path[at..].split_once('/') {
        let set = if rest.starts_with("src/") || rest.starts_with("test/") {
            Some(seg)
        } else if path[..at].ends_with("/src/") || &path[..at] == "src/" {
            seg.strip_suffix("Main").or_else(|| seg.strip_suffix("Test"))
        } else {
            None
        };
        // A module directory before `src` (`okio/src/jvmMain`) names no set: keep looking.
        if let Some(platforms) = set.and_then(kotlin_platforms_of_set) {
            return Some((platforms, at));
        }
        at += seg.len() + 1;
    }
    None
}

/// Whether two Kotlin files are built for a common platform, as far as their paths say.
pub(crate) fn kotlin_platforms_meet(a: &str, b: &str) -> bool {
    kotlin_platforms(a).zip(kotlin_platforms(b)).is_none_or(|(a, b)| a & b != 0)
}

/// Kotlin: the members of an `expect` class do not say `expect` themselves.
pub(super) fn kotlin_members_of_expect(symbols: &mut [ResolverSymbol]) {
    let classes: HashSet<(i64, String)> = symbols
        .iter()
        .filter(|s| s.is_kt_expect() && !matches!(s.kind, SymbolKind::Function | SymbolKind::Method))
        .map(|s| (s.file_id, s.qualified_name().to_string()))
        .collect();
    if classes.is_empty() {
        return;
    }
    let files: HashSet<i64> = classes.iter().map(|(file, _)| *file).collect();
    for s in symbols.iter_mut().filter(|s| files.contains(&s.file_id)) {
        let around = std::iter::successors(s.qualified_name().rsplit_once_cc(), |(owner, _)| owner.rsplit_once_cc());
        if around.into_iter().any(|(owner, _)| classes.contains(&(s.file_id, owner.to_string()))) {
            s.flags |= crate::store::SYM_FLAG_KT_EXPECT;
        }
    }
}

/// Kotlin: only the `expect` declaration says which parameters have a default. An `actual` one with
/// as many parameters takes as few arguments.
pub(super) fn kotlin_defaults_of_expect(symbols: &mut [ResolverSymbol]) {
    let mut fewest: HashMap<(&str, u8), u8> = HashMap::default();
    let has_params = |s: &ResolverSymbol| matches!(s.kind, SymbolKind::Function | SymbolKind::Method | SymbolKind::Class);
    for s in symbols.iter().filter(|s| s.is_kt_expect() && has_params(s)) {
        let min = fewest.entry((s.qualified_name(), s.arity_max)).or_insert(s.arity_min);
        *min = s.arity_min.min(*min);
    }
    let of_expect = |s: &ResolverSymbol| fewest.get(&(s.qualified_name(), s.arity_max)).copied();
    let actual = symbols.iter().enumerate().filter(|(_, s)| s.is_kt_actual());
    let lower: Vec<(usize, u8)> =
        actual.filter_map(|(i, s)| of_expect(s).filter(|min| *min < s.arity_min).map(|min| (i, min))).collect();
    for (i, min) in lower {
        symbols[i].arity_min = min;
    }
}

/// Kotlin: a function that overrides another must not repeat its defaults. It takes as few arguments
/// as the one of the nearest base that has as many parameters, or any number up to its own when that
/// base is not in the repo.
pub(super) fn kotlin_defaults_of_base(symbols: &mut [ResolverSymbol], supertypes: &[(i64, String, String)], files: &[FileRecord]) {
    let kotlin: HashSet<i64> = files.iter().filter(|f| f.language == Language::Kotlin).map(|f| f.id).collect();
    let is_member = |s: &ResolverSymbol| s.kind == SymbolKind::Method && !s.is_kt_ext() && kotlin.contains(&s.file_id);
    fn class_of(s: &ResolverSymbol) -> Option<&str> {
        s.qualified_name().rsplit_once_cc().map(|(owner, _)| owner.rsplit_cc().next().unwrap_or(owner))
    }
    let overriding: HashSet<&str> =
        symbols.iter().filter(|s| is_member(s) && s.is_kt_override() && s.arity_min > 0).map(|s| s.name()).collect();
    if overriding.is_empty() {
        return;
    }
    let mut bases: HashMap<&str, Vec<&str>> = HashMap::default();
    for (_, class, base) in supertypes.iter().filter(|(file, ..)| kotlin.contains(file)) {
        bases.entry(class.rsplit_cc().next().unwrap_or(class)).or_default().push(base.rsplit('.').next().unwrap_or(base));
    }
    let mut declared: HashMap<(&str, &str, u8), u8> = HashMap::default();
    for s in symbols.iter().filter(|s| is_member(s) && !s.is_kt_override() && overriding.contains(s.name())) {
        let Some(class) = class_of(s) else { continue };
        let min = declared.entry((class, s.name(), s.arity_max)).or_insert(s.arity_min);
        *min = s.arity_min.min(*min);
    }
    // The classes are matched by name, and a repo can have a thousand with one name (`A`).
    for all in bases.values_mut() {
        all.sort_unstable();
        all.dedup();
    }
    let known: HashSet<(&str, u8)> = declared.keys().map(|(_, name, count)| (*name, *count)).collect();
    let fewest = |class: &str, name: &str, count: u8| {
        let mut min = None;
        let mut seen: HashSet<&str> = HashSet::from_iter([class]);
        let mut above = vec![class];
        while let Some(class) = above.pop() {
            for &base in bases.get(class).into_iter().flatten() {
                if seen.insert(base) {
                    min = min.into_iter().chain(declared.get(&(base, name, count)).copied()).min();
                    above.push(base);
                }
            }
        }
        min.unwrap_or(0)
    };
    let mut lower: Vec<(usize, u8)> = Vec::new();
    let mut found: HashMap<(&str, &str, u8), u8> = HashMap::default();
    for (i, s) in symbols.iter().enumerate().filter(|(_, s)| is_member(s) && s.is_kt_override() && s.arity_min > 0) {
        let Some(class) = class_of(s) else { continue };
        let (name, count) = (s.name(), s.arity_max);
        let min = match known.contains(&(name, count)) {
            true => *found.entry((class, name, count)).or_insert_with(|| fewest(class, name, count)),
            false => 0,
        };
        if min < s.arity_min {
            lower.push((i, min));
        }
    }
    for (i, min) in lower {
        symbols[i].arity_min = min;
    }
}

pub(super) fn parent_dir(rel_path: &str) -> &str {
    match rel_path.rfind('/') {
        Some(idx) => &rel_path[..idx],
        None => "",
    }
}

/// A private Rust item in `def` is visible to its own module and that module's children: files
/// under the folder of `mod.rs` / `lib.rs` / `main.rs`, or under `walk/` for `walk.rs`. A sibling
/// file (`incremental.rs` next to `walk.rs`) cannot call it.
pub(super) fn rust_private_visible(def: &str, user: &str) -> bool {
    let file = def.rsplit('/').next().unwrap_or(def);
    let dir = if matches!(file, "mod.rs" | "lib.rs" | "main.rs") {
        parent_dir(def)
    } else {
        def.strip_suffix(".rs").unwrap_or(def)
    };
    dir.is_empty() || user.strip_prefix(dir).is_some_and(|rest| rest.starts_with('/'))
}

pub(super) fn file_stem_path(rel_path: &str) -> String {
    let p = Path::new(rel_path);
    match (p.parent(), p.file_stem()) {
        (Some(par), Some(stem)) => {
            let par_s = par.to_string_lossy().replace('\\', "/");
            let stem_s = stem.to_string_lossy();
            if par_s.is_empty() {
                stem_s.into_owned()
            } else {
                format!("{}/{}", par_s, stem_s)
            }
        }
        _ => rel_path.to_string(),
    }
}

/// Whether a file of the index has no ending: a program that starts with `#!`. `require 'rubocop'` in
/// `exe/rubocop` is not that file but `lib/rubocop.rb`, and Python imports only files with an ending.
pub(super) fn is_program(path: &str) -> bool {
    !path.rsplit('/').next().unwrap_or(path).contains('.')
}

/// Go: whether the file is none of the package that others import. Helpers as `test_utils.go` and those in a folder `testutil`
/// are parts of theirs.
pub(super) fn is_go_test(path: &str) -> bool {
    path.ends_with("_test.go")
}

pub(super) fn try_match_file(candidate_base: &str, path_to_id: &HashMap<&str, i64>) -> Option<i64> {
    let norm = normalize_rel_path(candidate_base);
    if norm.is_empty() {
        return None;
    }
    if let Some(&id) = path_to_id.get(norm.as_str()).filter(|_| !is_program(&norm)) {
        return Some(id);
    }

    // Handle ESM TypeScript imports ending in .js/.mjs/.cjs referencing .ts/.tsx
    let stripped = norm
        .strip_suffix(".js")
        .or_else(|| norm.strip_suffix(".mjs"))
        .or_else(|| norm.strip_suffix(".cjs"))
        .or_else(|| norm.strip_suffix(".jsx"))
        .unwrap_or(&norm);

    const EXTS: &[&str] = &[
        ".ts",
        ".tsx",
        ".mts",
        ".js",
        ".jsx",
        ".mjs",
        ".py",
        ".rs",
        ".go",
        ".cs",
        ".java",
        ".kt",
        ".swift",
    ];
    let mut buf = String::with_capacity(stripped.len() + 12);
    buf.push_str(stripped);
    let base_len = buf.len();
    for ext in EXTS {
        buf.truncate(base_len);
        buf.push_str(ext);
        if let Some(&id) = path_to_id.get(buf.as_str()) {
            return Some(id);
        }
    }

    const INDEX_FILES: &[&str] = &[
        "/index.ts",
        "/index.tsx",
        "/index.js",
        "/index.jsx",
        "/mod.rs",
        "/__init__.py",
    ];
    for idx in INDEX_FILES {
        buf.truncate(base_len);
        buf.push_str(idx);
        if let Some(&id) = path_to_id.get(buf.as_str()) {
            return Some(id);
        }
    }
    None
}

/// The package or namespace each Kotlin and PHP file declares.
pub(super) type DeclaredPackages = HashMap<i64, Box<str>>;

/// PHP: what a file imports with `use function A\helper as h;`, as the name in the file, the
/// namespace and the name of the function.
pub(super) type PhpFunctions = HashMap<i64, Vec<(Box<str>, Box<str>, Box<str>)>>;

/// Java and Kotlin: the package and the class of an import (`a.b` and `C` of `a.b.C.member`). The
/// class is the first capitalized name; without one, the last name (`okio` and `buffer`).
pub(super) fn jvm_import_parts(raw: &str) -> (&str, &str) {
    let mut start = 0;
    let mut class = raw;
    for seg in raw.split('.') {
        class = seg;
        if seg.starts_with(|c: char| c.is_uppercase()) {
            break;
        }
        start += seg.len() + 1;
    }
    let start = start.min(raw.len() - class.len());
    (raw[..start].trim_end_matches('.'), class)
}

/// Whether the last folders of `dir` spell `package` (`src/main/java/a/b` and `a.b`).
pub(super) fn dir_is_package(dir: &str, package: &str) -> bool {
    let same = |d: u8, p: u8| d == p || (d == b'/' && p == b'.');
    dir.len() >= package.len()
        && dir.bytes().rev().zip(package.bytes().rev()).all(|(d, p)| same(d, p))
        && (dir.len() == package.len()
            || package.is_empty()
            || dir.as_bytes()[dir.len() - package.len() - 1] == b'/')
}

/// Java and Kotlin: the file of the class an import names, be it `a.b.C`, a nested `a.b.C.D` or a
/// member `a.b.C.m`. That file is called after the class and belongs to the package the import
/// gives. A file of another package is another class, even when no other file has the name:
/// `java.nio.file.Path` is not the repo's `io/ktor/util/Path.kt`.
pub(super) fn jvm_class_file(
    src_file: &FileRecord,
    raw: &str,
    stem_to_ids: &HashMap<&str, Vec<i64>>,
    file_by_id: &HashMap<i64, &FileRecord>,
    declared: &DeclaredPackages,
) -> Option<i64> {
    let (package, class) = jvm_import_parts(raw);
    let mut best: Option<((usize, std::cmp::Reverse<usize>), i64)> = None;
    let mut tied = false;
    for &id in stem_to_ids.get(class)? {
        let Some(f) = file_by_id.get(&id).filter(|f| f.id != src_file.id) else {
            continue;
        };
        let named = match (f.language, declared.get(&id)) {
            (Language::Kotlin, Some(p)) => **p == *package,
            (Language::Java | Language::Kotlin, _) => dir_is_package(parent_dir(&f.path), package),
            _ => false,
        };
        if !named {
            continue;
        }
        // Several source trees hold the class: the nearest one. With no folder in common it is the
        // one nearest to the root: `guava-tests/` tests `guava/`, not `android/guava/`.
        let shared = crate::graph::shared_dir_prefix_depth(&src_file.path, &f.path);
        let near = (shared, std::cmp::Reverse(f.path.matches('/').count()));
        match best {
            Some((other, _)) if near < other => {}
            Some((other, _)) if near == other => tied = true,
            _ => {
                best = Some((near, id));
                tied = false;
            }
        }
    }
    best.filter(|_| !tied).map(|(_, id)| id)
}

/// Java and Kotlin: a name written like a class (`Path`, `T`), not like a method or a constant
/// (`sort`, `MAX_SIZE`).
pub(super) fn jvm_class_like(name: &str) -> bool {
    name.starts_with(|c: char| c.is_uppercase()) && (name.len() == 1 || name.contains(|c: char| c.is_lowercase()))
}

/// Java and Kotlin: whether an import names a member of a class (`a.b.C.sort`, `a.b.C.MAX_SIZE`)
/// and not a class. It makes that one name visible: neither `C` nor its nested classes.
pub(super) fn names_jvm_member(language: Language, raw: &str) -> bool {
    language.is_jvm()
        && raw
            .rsplit_once('.')
            .is_some_and(|(path, last)| last != "*" && !jvm_class_like(last) && path.split('.').any(jvm_class_like))
}

pub(super) fn resolve_module_to_file(
    src_file: &FileRecord,
    raw_module: &str,
    path_to_id: &HashMap<&str, i64>,
    stem_to_ids: &HashMap<&str, Vec<i64>>,
    file_by_id: &HashMap<i64, &FileRecord>,
    tsconfig: &TsConfigPaths,
    rust_crates: &HashMap<String, String>,
    py_roots: &[String],
    all_path_segments: &HashSet<&str>,
    php_classes: &HashMap<String, Option<i64>>,
    declared: &DeclaredPackages,
) -> Option<i64> {
    let raw = raw_module.trim().trim_matches('"').trim_matches('\'');
    if raw.is_empty() {
        return None;
    }

    let src_dir = parent_dir(&src_file.path);

    match src_file.language {
        Language::TypeScript | Language::Tsx | Language::JavaScript => {
            if raw.starts_with('.') {
                let joined = if src_dir.is_empty() {
                    raw.to_string()
                } else {
                    format!("{}/{}", src_dir, raw)
                };
                // `require('./app')` is `app.js` before it is a folder, and the `index.js` of that is the last choice.
                let folder = normalize_rel_path(&joined);
                let index = || try_match_file(&format!("{folder}/index"), path_to_id);
                // `require('../bin/cli')` can also be the program `bin/cli`.
                let program = || path_to_id.get(folder.as_str()).copied().filter(|id| file_by_id.get(id).is_some_and(|f| f.language.is_js()));
                let found = try_match_file(&joined, path_to_id).or_else(program);
                let Some(mains) = tsconfig.folder_mains.get(&folder) else { return found.or_else(index) };
                let is_file = found.is_some() && found != index();
                return found.filter(|_| is_file).or_else(|| mains.iter().find_map(|main| try_match_file(main, path_to_id))).or_else(index);
            }
            // 1. Walk up ancestor directories to resolve against the nearest enclosing
            // `tsconfig.json` / `jsconfig.json` first (so `apps/web` and `_migration/web`
            // each resolve `@/*` against their own `./src/*` without colliding!).
            let mut cur_dir = src_dir;
            loop {
                if let Some(dir_cfg) = tsconfig.by_dir.get(cur_dir) {
                    for (prefix, targets) in &dir_cfg.paths {
                        if let Some(rest) = raw.strip_prefix(prefix) {
                            if !prefix.ends_with('/')
                                && !rest.is_empty()
                                && !rest.starts_with('/')
                            {
                                continue;
                            }
                            for target in targets {
                                let cand = format!("{}{}", target, rest);
                                if let Some(id) = try_match_file(&cand, path_to_id) {
                                    return Some(id);
                                }
                            }
                        }
                    }
                    if let Some(bu) = &dir_cfg.base_url {
                        let base = format!("{}/{}", bu, raw);
                        if let Some(id) = try_match_file(&base, path_to_id) {
                            return Some(id);
                        }
                    }
                }
                if cur_dir.is_empty() {
                    break;
                }
                cur_dir = parent_dir(cur_dir);
            }

            // 2. Check monorepo workspace packages, preferring targets sharing the longest
            // common directory prefix with `src_file.path` when duplicate packages exist.
            for (prefix, targets) in &tsconfig.workspace_paths {
                if let Some(rest) = raw.strip_prefix(prefix) {
                    if !prefix.ends_with('/') && !rest.is_empty() && !rest.starts_with('/') {
                        continue;
                    }
                    if targets.len() <= 1 {
                        for target in targets {
                            let cand = format!("{}{}", target, rest);
                            if let Some(id) = try_match_file(&cand, path_to_id) {
                                return Some(id);
                            }
                        }
                    } else {
                        let mut ranked: Vec<&String> = targets.iter().collect();
                        ranked.sort_by(|a, b| {
                            common_dir_prefix_len(&src_file.path, b)
                                .cmp(&common_dir_prefix_len(&src_file.path, a))
                                .then_with(|| a.starts_with('_').cmp(&b.starts_with('_')))
                                .then_with(|| {
                                    a.matches('/').count().cmp(&b.matches('/').count())
                                })
                        });
                        for target in ranked {
                            let cand = format!("{}{}", target, rest);
                            if let Some(id) = try_match_file(&cand, path_to_id) {
                                return Some(id);
                            }
                        }
                    }
                }
            }

            // 3. Try direct repo-relative path (e.g. "src/auth/service")
            try_match_file(raw, path_to_id)
        }
        Language::Rust => {
            // Examples: "crate::store::GraphStore", "crate::model", "super::parser", "self::sub", "mod_name"
            let cleaned = raw.trim_start_lit("::");
            let segments: Vec<&str> = cleaned.split("::").filter(|s| !s.is_empty()).collect();
            if segments.is_empty() {
                return None;
            }
            if matches!(segments[0], "crate" | "self" | "super") || rust_crates.contains_key(segments[0]) {
                let path = cleaned.trim_end_lit("::");
                if let Some((file, 0)) = rust_module_file(src_file, path, path_to_id, file_by_id, rust_crates, None) {
                    return Some(file);
                }
            }
            // Locate crate root ("src", sibling `src` for `tests/`|`benches/`|`examples/`, or parent of `/src/`)
            let crate_src = if let Some(idx) = src_file.path.find("/src/") {
                format!("{}/src", &src_file.path[..idx])
            } else if src_file.path.starts_with("src/") {
                "src".to_string()
            } else if let Some(idx) = src_file
                .path
                .find("/tests/")
                .or_else(|| src_file.path.find("/benches/"))
                .or_else(|| src_file.path.find("/examples/"))
            {
                format!("{}/src", &src_file.path[..idx])
            } else if src_file.path.starts_with("tests/")
                || src_file.path.starts_with("benches/")
                || src_file.path.starts_with("examples/")
            {
                "src".to_string()
            } else {
                src_dir.to_string()
            };

            let try_segments = |base: &str, segs: &[&str]| -> Option<i64> {
                // Try longest prefix first (in case last segment is a symbol, e.g. crate::store::GraphStore)
                for take in (1..=segs.len()).rev() {
                    let joined = if base.is_empty() {
                        segs[..take].join("/")
                    } else {
                        format!("{}/{}", base, segs[..take].join("/"))
                    };
                    if let Some(id) = try_match_file(&joined, path_to_id) {
                        return Some(id);
                    }
                }
                None
            };

            let file_name = src_file.path.rsplit('/').next().unwrap_or(&src_file.path);
            let is_mod_root = matches!(file_name, "lib.rs" | "main.rs" | "mod.rs");
            let rust2018_submod_dir = if !is_mod_root {
                Some(file_stem_path(&src_file.path))
            } else {
                None
            };

            // An integration test, bench or example is its own crate: `crate::util` in
            // `tests/binary.rs` (root `tests/tests.rs` declaring `mod util;`) is `tests/util.rs`.
            let own_crate_dir = ["tests", "benches", "examples"].iter().find_map(|d| {
                if src_file.path.starts_with(&format!("{d}/")) {
                    Some(d.to_string())
                } else {
                    src_file.path.find(&format!("/{d}/")).map(|i| src_file.path[..i + 1 + d.len()].to_string())
                }
            })
            // `src/tests/..` is a module of the crate in `src`.
            .filter(|d| !d.split('/').any(|s| s == "src"));
            match segments[0] {
                "crate" => {
                    if let Some(id) = own_crate_dir
                        .as_deref()
                        .filter(|_| segments.len() > 1)
                        .and_then(|d| try_segments(d, &segments[1..]))
                    {
                        return Some(id);
                    }
                    if segments.len() > 1 {
                        return try_segments(&crate_src, &segments[1..])
                            .or_else(|| try_match_file(&format!("{}/lib", crate_src), path_to_id))
                            .or_else(|| try_match_file(&format!("{}/main", crate_src), path_to_id));
                    }
                    try_match_file(&format!("{}/lib", crate_src), path_to_id)
                        .or_else(|| try_match_file(&format!("{}/main", crate_src), path_to_id))
                }
                "self" => {
                    if segments.len() > 1 {
                        if let Some(ref sub_dir) = rust2018_submod_dir {
                            if let Some(id) = try_segments(sub_dir, &segments[1..]) {
                                return Some(id);
                            }
                        }
                        return try_segments(src_dir, &segments[1..]);
                    }
                    None
                }
                "super" => {
                    // In Rust, for a non-`mod.rs` submodule (`src/tabs/bar.rs`), the first `super`
                    // refers to the parent module (`src/tabs.rs` / `src/tabs/mod.rs`), whose children
                    // live in `src_dir` (`src/tabs/*`)! For `mod.rs`, the first `super` pops `parent_dir`.
                    let mut super_count = 0usize;
                    while super_count < segments.len() && segments[super_count] == "super" {
                        super_count += 1;
                    }
                    let pops = if is_mod_root {
                        super_count
                    } else {
                        super_count.saturating_sub(1)
                    };
                    let mut dir = src_dir.to_string();
                    for _ in 0..pops {
                        dir = parent_dir(&dir).to_string();
                    }
                    if super_count < segments.len() {
                        if let Some(id) = try_segments(&dir, &segments[super_count..]) {
                            return Some(id);
                        }
                        // Fallback: also try one level higher when non-mod.rs layout differs
                        if !is_mod_root {
                            let up = parent_dir(&dir);
                            if let Some(id) = try_segments(up, &segments[super_count..]) {
                                return Some(id);
                            }
                        }
                        return None;
                    }
                    // Bare `super` (`use super::Item;` where `raw_module == "super"`):
                    // resolve to parent module file (`src/tabs.rs` or `src/tabs/mod.rs` or `src/lib.rs`)
                    if !dir.is_empty() {
                        if let Some(id) = try_match_file(&dir, path_to_id)
                            .or_else(|| try_match_file(&format!("{}/mod", dir), path_to_id))
                            .or_else(|| try_match_file(&format!("{}/lib", dir), path_to_id))
                        {
                            return Some(id);
                        }
                    }
                    None
                }
                first => {
                    // Check known Cargo workspace crates first (`use other_crate::mod::Item;` or `use my_crate::Item;`)
                    if let Some(ws_src) = rust_crates.get(first) {
                        if segments.len() > 1 {
                            if let Some(id) = try_segments(ws_src, &segments[1..]) {
                                return Some(id);
                            }
                        }
                        if let Some(id) = try_match_file(&format!("{}/lib", ws_src), path_to_id) {
                            return Some(id);
                        }
                    }
                    // Rust 2018 child submodule (`src/tabs.rs` declaring `mod state;` -> `src/tabs/state.rs`)
                    if let Some(ref sub_dir) = rust2018_submod_dir {
                        if let Some(id) = try_segments(sub_dir, &segments) {
                            return Some(id);
                        }
                    }
                    // Could be sibling `mod foo;` or `use mycrate::foo::Bar;`
                    if let Some(id) = try_segments(src_dir, &segments) {
                        return Some(id);
                    }
                    if let Some(id) = try_segments(&crate_src, &segments) {
                        return Some(id);
                    }
                    if segments.len() > 1 {
                        if let Some(id) = try_segments(&crate_src, &segments[1..]) {
                            return Some(id);
                        }
                    }
                    None
                }
            }
        }
        Language::Python => {
            // Relative imports like ".utils", "..models.user"
            if raw.starts_with('.') {
                let dots = raw.chars().take_while(|c| *c == '.').count();
                let mut dir = src_dir.to_string();
                for _ in 1..dots {
                    dir = parent_dir(&dir).to_string();
                }
                let rest = raw[dots..].replace('.', "/");
                let joined = if rest.is_empty() {
                    dir
                } else if dir.is_empty() {
                    rest
                } else {
                    format!("{}/{}", dir, rest)
                };
                return try_match_file(&joined, path_to_id);
            }
            let first_seg = raw.split('.').next().unwrap_or(raw);
            if !all_path_segments.contains(first_seg) {
                return None;
            }
            let as_path = raw.replace('.', "/");
            let is_stdlib = is_python_stdlib_top_module(first_seg);

            // Helper: try nearest-first Python service roots (`py_roots` is pre-sorted by descending
            // length so matching ancestor roots are already visited longest/nearest first!).
            let try_py_path = |mod_path: &str| -> Option<i64> {
                // 1. Configured `py_roots` that are ancestors of `src_file.path` (nearest service root first!)
                for root in py_roots.iter().filter(|r| {
                    src_file.path.starts_with(r.as_str())
                        && src_file.path.as_bytes().get(r.len()) == Some(&b'/')
                }) {
                    if let Some(id) = try_match_file(&format!("{}/{}", root, mod_path), path_to_id)
                    {
                        return Some(id);
                    }
                }

                // 2. Walk enclosing ancestor directories of `src_file` (handles multi-service monorepos
                // without `pyproject.toml`, e.g. `services/rfi/rfi.selfcheck.py` doing `from app.severity import ...`
                // or `from severity import ...` on `sys.path[0]`). Guard single-segment stdlib names so
                // `import logging` / `import types` never hijack a local `logging.py` / `types.py`.
                let is_multi_seg = mod_path.contains('/');
                if !is_stdlib || is_multi_seg {
                    let mut cur = src_dir;
                    while !cur.is_empty() {
                        // For single-segment imports, allow `src_dir` (script dir) or `anc/src`,
                        // and allow ancestor dirs for multi-segment package imports (`app.severity`).
                        if is_multi_seg || cur == src_dir {
                            if let Some(id) =
                                try_match_file(&format!("{}/{}", cur, mod_path), path_to_id)
                            {
                                if id != src_file.id {
                                    return Some(id);
                                }
                            }
                        }
                        if let Some(id) =
                            try_match_file(&format!("{}/src/{}", cur, mod_path), path_to_id)
                        {
                            if id != src_file.id {
                                return Some(id);
                            }
                        }
                        cur = parent_dir(cur);
                    }
                }

                // 2b. A file under a `tests/` / `test/` directory importing the module under test by
                // its bare name (`svc/tests/test_main.py: import main` -> `svc/main.py`): pytest puts
                // the directory holding `tests/` on `sys.path` (`conftest.py` / `pythonpath`).
                if !is_multi_seg && !is_stdlib {
                    let mut cur = src_dir;
                    while !cur.is_empty() {
                        let (parent, last) = cur.rsplit_once('/').unwrap_or(("", cur));
                        if matches!(last, "tests" | "test") {
                            let cand = if parent.is_empty() {
                                mod_path.to_string()
                            } else {
                                format!("{}/{}", parent, mod_path)
                            };
                            if let Some(id) = try_match_file(&cand, path_to_id) {
                                if id != src_file.id {
                                    return Some(id);
                                }
                            }
                            break;
                        }
                        cur = parent;
                    }
                }

                // 3. Direct repo-relative path
                if let Some(id) = try_match_file(mod_path, path_to_id) {
                    return Some(id);
                }

                // 4. Remaining configured `py_roots` (cross-package monorepo imports, closest prefix first)
                let mut other_roots: Vec<&String> = py_roots.iter().collect();
                other_roots.sort_by(|a, b| {
                    common_dir_prefix_len(&src_file.path, b)
                        .cmp(&common_dir_prefix_len(&src_file.path, a))
                });
                for root in other_roots {
                    if let Some(id) = try_match_file(&format!("{}/{}", root, mod_path), path_to_id)
                    {
                        return Some(id);
                    }
                }
                None
            };

            if let Some(id) = try_py_path(&as_path) {
                return Some(id);
            }
            // Try dropping last segment (in case it's a symbol)
            if let Some(idx) = as_path.rfind('/') {
                let parent_mod = &as_path[..idx];
                if let Some(id) = try_py_path(parent_mod) {
                    return Some(id);
                }
            }
            None
        }
        Language::Java | Language::Kotlin => {
            if raw.starts_with("__kt_package__:") {
                return None;
            }
            jvm_class_file(src_file, raw, stem_to_ids, file_by_id, declared)
        }
        Language::Go | Language::CSharp => {
            if raw.starts_with("__cs_namespace__:") {
                return None;
            }
            let as_path = raw.replace('.', "/");
            if let Some(id) = try_match_file(&as_path, path_to_id) {
                return Some(id);
            }
            // Suffix match on last 1–2 segments against repo file stems
            let tail = as_path.rsplit('/').next().unwrap_or(&as_path);
            // C# `using A.B;` opens a namespace: a file that happens to be called `B.cs` is no
            // part of it. Only `using static A.B;` and `using X = A.B;` name a type.
            let names_type =
                src_file.language != Language::CSharp || raw.starts_with("static ") || raw.contains('=');
            if let Some(ids) = stem_to_ids.get(tail).filter(|_| names_type) {
                if ids.len() == 1 && ids[0] != src_file.id {
                    return Some(ids[0]);
                }
                if ids.len() > 1 && src_file.language == Language::CSharp {
                    let suffix = format!("/{as_path}");
                    let suffix_matches: Vec<(i64, &str)> = ids
                        .iter()
                        .copied()
                        .filter(|&id| id != src_file.id)
                        .filter_map(|id| {
                            let f = file_by_id.get(&id)?;
                            let stem_path = f.path.rsplit_once('.').map(|(p, _)| p).unwrap_or(&f.path);
                            if stem_path == as_path || stem_path.ends_with(&suffix) {
                                Some((id, f.path.as_str()))
                            } else {
                                None
                            }
                        })
                        .collect();
                    if suffix_matches.len() == 1 {
                        return Some(suffix_matches[0].0);
                    }
                    if suffix_matches.len() > 1 {
                        let mut best_d = 0usize;
                        let mut best_id: Option<i64> = None;
                        let mut tied = false;
                        for (id, p) in &suffix_matches {
                            let d = crate::graph::shared_dir_prefix_depth(&src_file.path, p);
                            if d > best_d {
                                best_d = d;
                                best_id = Some(*id);
                                tied = false;
                            } else if d == best_d && d > 0 {
                                tied = true;
                            }
                        }
                        if best_d >= 1 && !tied {
                            return best_id;
                        }
                    }
                }
            }
            None
        }
        Language::C | Language::Cpp => {
            let inc = raw
                .trim_matches(|c| matches!(c, '"' | '\'' | '<' | '>'))
                .replace('\\', "/");
            let inc = inc.trim_start_lit("./");
            if inc.is_empty() {
                return None;
            }
            // 1. Relative to `src_dir` (normalizing `..` segments)
            let rel_joined = if src_dir.is_empty() {
                inc.to_string()
            } else {
                normalize_rel_path(&format!("{}/{}", src_dir, inc))
            };
            if let Some(&id) = path_to_id.get(rel_joined.as_str()) {
                if id != src_file.id {
                    return Some(id);
                }
            }
            // 2. Exact repo-relative path
            if let Some(&id) = path_to_id.get(inc) {
                if id != src_file.id {
                    return Some(id);
                }
            }
            // 3. Path-suffix match across repo files (e.g. `#include "fmt/core.h"` -> `include/fmt/core.h`)
            let fname = inc.rsplit('/').next().unwrap_or(inc);
            let stem = fname.rsplit_once('.').map(|(s, _)| s).unwrap_or(fname);
            let suffix = format!("/{}", inc);
            if let Some(ids) = stem_to_ids.get(stem) {
                let mut best: Option<(usize, usize, i64)> = None;
                for &id in ids {
                    if id == src_file.id {
                        continue;
                    }
                    let Some(df) = file_by_id.get(&id) else {
                        continue;
                    };
                    if !df.language.is_c() {
                        continue;
                    }
                    if df.path == inc || df.path.ends_with(&suffix) {
                        let depth = crate::graph::shared_dir_prefix_depth(&src_file.path, &df.path);
                        let key = (depth, usize::MAX - df.path.len(), id);
                        if best.map_or(true, |b| key.0 > b.0 || (key.0 == b.0 && key.1 > b.1)) {
                            best = Some(key);
                        }
                    }
                }
                if let Some((_, _, id)) = best {
                    return Some(id);
                }
            }
            None
        }
        Language::Php => {
            if raw.starts_with("__php_ns__:") {
                return None;
            }
            let norm = raw.trim().trim_start_matches('\\').replace('\\', "/");
            if norm.is_empty() {
                return None;
            }
            // `use A\B\C`: the file `C.php` that declares `namespace A\B`, if exactly one does.
            if let Some(Some(id)) = php_classes.get(norm.as_str()) {
                if *id != src_file.id {
                    return Some(*id);
                }
            }
            // An include path (`require 'lib/x.php'`) or a file laid out like its namespace.
            // Only PHP paths: the other languages' extensions never name a PHP file.
            let exact = normalize_rel_path(&norm);
            if let Some(&id) = path_to_id.get(exact.as_str()) {
                return Some(id);
            }
            if let Some(&id) = path_to_id.get(format!("{exact}.php").as_str()) {
                return Some(id);
            }
            let tail = norm.rsplit('/').next().unwrap_or(&norm);
            let suffix = format!("/{norm}");
            if let Some(ids) = stem_to_ids.get(tail) {
                let mut best: Option<(usize, usize, i64)> = None;
                for &id in ids {
                    if id == src_file.id {
                        continue;
                    }
                    let Some(df) = file_by_id.get(&id) else {
                        continue;
                    };
                    if df.language != Language::Php {
                        continue;
                    }
                    let stem_path = df.path.rsplit_once('.').map(|(p, _)| p).unwrap_or(&df.path);
                    let suffix_match = stem_path == norm || stem_path.ends_with(&suffix);
                    // A file that declares another namespace holds another class: `use Exception;`
                    // is not `Illuminate\Foundation\Exceptions\Renderer\Exception`.
                    let namespace = norm.rsplit_once('/').map_or("", |(ns, _)| ns);
                    let same_namespace = declared.get(&id).is_none_or(|ns| **ns == *namespace);
                    if same_namespace && (suffix_match || ids.len() == 1) {
                        let depth = crate::graph::shared_dir_prefix_depth(&src_file.path, &df.path);
                        let key = (usize::from(suffix_match), depth, id);
                        if best.map_or(true, |b| key.0 > b.0 || (key.0 == b.0 && key.1 > b.1)) {
                            best = Some(key);
                        }
                    }
                }
                if let Some((_, _, id)) = best {
                    return Some(id);
                }
            }
            None
        }
        Language::Ruby => {
            let norm = raw.trim().trim_start_lit("./").replace('\\', "/");
            if norm.is_empty() {
                return None;
            }
            let rel = if src_dir.is_empty() {
                norm.clone()
            } else {
                normalize_rel_path(&format!("{}/{}", src_dir, norm))
            };
            if let Some(id) = try_match_file(&rel, path_to_id) {
                return Some(id);
            }
            if let Some(id) = try_match_file(&norm, path_to_id) {
                return Some(id);
            }
            let lib_path = format!("lib/{}", norm);
            if let Some(id) = try_match_file(&lib_path, path_to_id) {
                return Some(id);
            }
            let tail = norm.rsplit('/').next().unwrap_or(&norm);
            let tail_stem = tail.strip_suffix(".rb").unwrap_or(tail);
            let suffix = format!("/{}", norm.strip_suffix(".rb").unwrap_or(&norm));
            if let Some(ids) = stem_to_ids.get(tail_stem) {
                let mut best: Option<(usize, usize, i64)> = None;
                for &id in ids {
                    if id == src_file.id {
                        continue;
                    }
                    let Some(df) = file_by_id.get(&id) else {
                        continue;
                    };
                    if df.language != Language::Ruby {
                        continue;
                    }
                    let stem_path = df.path.rsplit_once('.').map(|(p, _)| p).unwrap_or(&df.path);
                    if stem_path == norm.strip_suffix(".rb").unwrap_or(&norm)
                        || stem_path.ends_with(&suffix)
                    {
                        let depth = crate::graph::shared_dir_prefix_depth(&src_file.path, &df.path);
                        let key = (depth, usize::MAX - df.path.len(), id);
                        if best.map_or(true, |b| key.0 > b.0 || (key.0 == b.0 && key.1 > b.1)) {
                            best = Some(key);
                        }
                    }
                }
                if let Some((_, _, id)) = best {
                    return Some(id);
                }
            }
            None
        }
        _ => None,
    }
}

/// Resolve an exact Rust submodule path (`super::state`, `crate::tabs::saved`, `self::state`, `state`)
/// to a `.rs` or `/mod.rs` file WITHOUT dropping the final segment (so `use crate::store::GraphStore;`
/// does NOT falsely treat `GraphStore` as a submodule, while `use super::state;` and `use super::{saved, state};`
/// bind directly to `state.rs` and `saved.rs`!).
pub(super) fn resolve_rust_exact_submodule(
    src_file: &FileRecord,
    raw_path: &str,
    path_to_id: &HashMap<&str, i64>,
    rust_crates: &HashMap<String, String>,
) -> Option<i64> {
    let cleaned = raw_path.trim().trim_start_lit("::").trim_end_lit("::");
    let segments: Vec<&str> = cleaned.split("::").filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        return None;
    }
    let src_dir = parent_dir(&src_file.path);
    let crate_src = if let Some(idx) = src_file.path.find("/src/") {
        format!("{}/src", &src_file.path[..idx])
    } else if src_file.path.starts_with("src/") {
        "src".to_string()
    } else if let Some(idx) = src_file
        .path
        .find("/tests/")
        .or_else(|| src_file.path.find("/benches/"))
        .or_else(|| src_file.path.find("/examples/"))
    {
        format!("{}/src", &src_file.path[..idx])
    } else if src_file.path.starts_with("tests/")
        || src_file.path.starts_with("benches/")
        || src_file.path.starts_with("examples/")
    {
        "src".to_string()
    } else {
        src_dir.to_string()
    };

    let file_name = src_file.path.rsplit('/').next().unwrap_or(&src_file.path);
    let is_mod_root = matches!(file_name, "lib.rs" | "main.rs" | "mod.rs");
    let rust2018_submod_dir = if !is_mod_root {
        Some(file_stem_path(&src_file.path))
    } else {
        None
    };

    let try_exact = |base: &str, segs: &[&str]| -> Option<i64> {
        if segs.is_empty() {
            return None;
        }
        let joined = if base.is_empty() {
            segs.join("/")
        } else {
            format!("{}/{}", base, segs.join("/"))
        };
        try_match_file(&joined, path_to_id)
    };

    match segments[0] {
        "crate" => try_exact(&crate_src, &segments[1..]),
        "self" => {
            if let Some(ref sub_dir) = rust2018_submod_dir {
                if let Some(id) = try_exact(sub_dir, &segments[1..]) {
                    return Some(id);
                }
            }
            try_exact(src_dir, &segments[1..])
        }
        "super" => {
            let mut super_count = 0usize;
            while super_count < segments.len() && segments[super_count] == "super" {
                super_count += 1;
            }
            let pops = if is_mod_root {
                super_count
            } else {
                super_count.saturating_sub(1)
            };
            let mut dir = src_dir.to_string();
            for _ in 0..pops {
                dir = parent_dir(&dir).to_string();
            }
            if let Some(id) = try_exact(&dir, &segments[super_count..]) {
                return Some(id);
            }
            if !is_mod_root {
                let up = parent_dir(&dir);
                if let Some(id) = try_exact(up, &segments[super_count..]) {
                    return Some(id);
                }
            }
            None
        }
        first => {
            if let Some(ws_src) = rust_crates.get(first) {
                if let Some(id) = try_exact(ws_src, &segments[1..]) {
                    return Some(id);
                }
            }
            if let Some(ref sub_dir) = rust2018_submod_dir {
                if let Some(id) = try_exact(sub_dir, &segments) {
                    return Some(id);
                }
            }
            try_exact(src_dir, &segments).or_else(|| try_exact(&crate_src, &segments))
        }
    }
}

/// A folder in which each file is a crate of its own.
fn is_rust_target_dir(dir: &str) -> bool {
    matches!(dir.rsplit('/').next(), Some("tests" | "examples" | "benches")) || dir == "src/bin" || dir.ends_with("/src/bin")
}

/// Rust: the folder of the modules of the crate that a file belongs to, and the file at its root:
/// `src` and `src/lib.rs`, `src/bin/tool` and `src/bin/tool/main.rs`, `tests/it` and
/// `tests/it/main.rs`. A file directly in `tests`, `examples`, `benches` or `src/bin` is a root.
fn rust_crate_root<'p>(src_file: &'p FileRecord, path_to_id: &HashMap<&str, i64>) -> Option<(&'p str, i64)> {
    let mut dir = parent_dir(&src_file.path);
    if is_rust_target_dir(dir) {
        return Some((dir, *path_to_id.get(src_file.path.as_str())?));
    }
    loop {
        for root in ["lib.rs", "main.rs"] {
            let path = if dir.is_empty() { root.to_string() } else { format!("{dir}/{root}") };
            if let Some(&id) = path_to_id.get(path.as_str()) {
                return Some((dir, id));
            }
        }
        if dir.is_empty() {
            return None;
        }
        dir = parent_dir(dir);
    }
}

/// The modules that a Rust file makes visible under a name, by `mod a;` or `use other::a;`.
pub(super) type RustModReexports = HashMap<i64, HashMap<String, i64>>;

/// Rust: the file that holds the module of a path of the own repo: `crate::a::b`, `super::a`,
/// `self`, `my_crate::a`, and how many names at the end of the path are no file: `mod b { .. }` in
/// `a.rs`, or a type. With `reexports`, `crate::a` can be what the root of the crate imports.
/// `None` when the path starts with a module that is no file.
pub(super) fn rust_module_file(
    src_file: &FileRecord,
    path: &str,
    path_to_id: &HashMap<&str, i64>,
    file_by_id: &HashMap<i64, &FileRecord>,
    rust_crates: &HashMap<String, String>,
    reexports: Option<&RustModReexports>,
) -> Option<(i64, usize)> {
    let is_file = |path: String| path_to_id.get(path.as_str()).copied();
    let module_of = |dir: &str, name: &str| {
        let file = if dir.is_empty() { name.to_string() } else { format!("{dir}/{name}") };
        is_file(format!("{file}.rs")).or_else(|| is_file(format!("{file}/mod.rs")))
    };
    let child = |file: i64, name: &str| {
        let path = file_by_id.get(&file)?.path.as_str();
        let (dir, stem) = (parent_dir(path), file_stem_path(path));
        let is_root = matches!(stem.rsplit('/').next(), Some("lib" | "main" | "mod")) || is_rust_target_dir(dir);
        module_of(if is_root { dir } else { &stem }, name).or_else(|| reexports?.get(&file)?.get(name).copied())
    };
    let mut names = path.split("::").peekable();
    let first = names.next()?;
    let own = path_to_id.get(src_file.path.as_str()).copied()?;
    let mut file = if let Some(dir) = rust_crates.get(first) {
        try_match_file(&format!("{dir}/lib"), path_to_id)?
    } else {
        match first {
            "crate" => rust_crate_root(src_file, path_to_id)?.1,
            "self" => own,
            "super" => {
                let (root_dir, root) = rust_crate_root(src_file, path_to_id)?;
                let inside = src_file.path.strip_prefix(root_dir)?.trim_start_matches('/').strip_suffix(".rs")?;
                let mut module = if own == root { "" } else { inside.strip_suffix("/mod").unwrap_or(inside) };
                loop {
                    if module.is_empty() {
                        return None;
                    }
                    module = parent_dir(module);
                    if names.next_if_eq(&"super").is_none() {
                        break;
                    }
                }
                if module.is_empty() { root } else { module_of(root_dir, module)? }
            }
            name => child(own, name)?,
        }
    };
    while let Some(next) = names.peek().and_then(|name| child(file, name)) {
        file = next;
        names.next();
    }
    Some((file, names.count()))
}

/// Follow TS/JS barrel re-exports (`export * from './...'`, `export { Foo as Bar } from './...'`)
/// up to depth 6 using memoized BFS so cross-package imports link straight to defining symbols.
pub(super) fn resolve_through_barrels<'a>(
    start_fid: i64,
    sym_name: &'a str,
    syms_by_file_name: &SymsByFileName,
    barrel_star: &HashMap<i64, Vec<i64>>,
    barrel_named: &'a BarrelNamed,
    cache: &mut BarrelCache,
) -> Option<(i64, i64)> {
    // Fast path: direct non-method value symbol in `start_fid` at depth 0 (avoids BFS and cache churn).
    if let Some(list) = syms_by_file_name.get(&(start_fid, sym_name)) {
        if let Some(s) = list.iter().find(|s| {
            !matches!(
                s.kind,
                SymbolKind::Method | SymbolKind::TypeAlias | SymbolKind::Interface
            )
        }) {
            return Some((start_fid, s.id));
        }
    }
    if let Some(&hit) = cache.get(&start_fid).and_then(|m| m.get(sym_name)) {
        return hit;
    }

    let mut visited: HashSet<(i64, &'a str)> = HashSet::new();
    let mut queue: std::collections::VecDeque<(i64, &'a str, usize)> =
        std::collections::VecDeque::new();
    visited.insert((start_fid, sym_name));
    queue.push_back((start_fid, sym_name, 0));

    let mut found: Option<(i64, i64)> = None;
    let mut found_depth: Option<usize> = None;
    while let Some((fid, name, depth)) = queue.pop_front() {
        if let Some(fd) = found_depth {
            if depth > fd {
                break;
            }
        }
        if let Some(list) = syms_by_file_name.get(&(fid, name)) {
            // Barrel / module exports target top-level value symbols (`Function | Class | Constant | Enum`)
            // over `TypeAlias | Interface` (e.g. NestJS exporting both `function Injectable` and `type Injectable`)
            // and never `Type::method` when a free symbol exists!
            let value_sym = list.iter().find(|s| {
                !matches!(
                    s.kind,
                    SymbolKind::Method | SymbolKind::TypeAlias | SymbolKind::Interface
                )
            });
            let non_method_sym = list.iter().find(|s| s.kind != SymbolKind::Method);
            if let Some(s) = value_sym {
                found = Some((fid, s.id));
                break;
            } else if found.is_none() {
                if let Some(s) = non_method_sym.or_else(|| list.first()) {
                    found = Some((fid, s.id));
                    found_depth = Some(depth);
                }
            }
        }
        if depth >= 6 {
            continue;
        }
        if let Some((next_fid, orig_name)) = barrel_named.get(&fid).and_then(|m| m.get(name)) {
            let next_name = orig_name;
            if visited.insert((next_fid, next_name)) {
                queue.push_back((next_fid, next_name, depth + 1));
            }
        }
        if let Some(star_targets) = barrel_star.get(&fid) {
            for &next_fid in star_targets {
                if visited.insert((next_fid, name)) {
                    queue.push_back((next_fid, name, depth + 1));
                }
            }
        }
    }

    cache
        .entry(start_fid)
        .or_default()
        .insert(sym_name.to_string(), found);
    found
}

/// Resolve Python `from pkg import submod` / `from . import submod` to an actual submodule file
/// (`pkg/submod.py` or `pkg/submod/__init__.py`) when one exists in the repo.
pub(super) fn resolve_py_submodule(
    src_file: &FileRecord,
    raw_module: &str,
    imported_name: &str,
    path_to_id: &HashMap<&str, i64>,
    py_roots: &[String],
    all_path_segments: &HashSet<&str>,
) -> Option<i64> {
    let raw = raw_module.trim().trim_matches('"').trim_matches('\'');
    if raw.is_empty()
        || imported_name.is_empty()
        || imported_name == "*"
        || !all_path_segments.contains(imported_name)
    {
        return None;
    }
    let src_dir = parent_dir(&src_file.path);
    if raw.starts_with('.') {
        let dots = raw.chars().take_while(|c| *c == '.').count();
        let mut dir = src_dir.to_string();
        for _ in 1..dots {
            dir = parent_dir(&dir).to_string();
        }
        let rest = raw[dots..].replace('.', "/");
        let joined = match (dir.is_empty(), rest.is_empty()) {
            (true, true) => imported_name.to_string(),
            (true, false) => format!("{}/{}", rest, imported_name),
            (false, true) => format!("{}/{}", dir, imported_name),
            (false, false) => format!("{}/{}/{}", dir, rest, imported_name),
        };
        return try_match_file(&joined, path_to_id);
    }
    let first_seg = raw.split('.').next().unwrap_or(raw);
    if !all_path_segments.contains(first_seg) {
        return None;
    }
    let base = format!("{}/{}", raw.replace('.', "/"), imported_name);
    // Nearest enclosing py_roots first (`py_roots` is pre-sorted by descending length!)
    for root in py_roots.iter().filter(|r| {
        src_file.path.starts_with(r.as_str())
            && src_file.path.as_bytes().get(r.len()) == Some(&b'/')
    }) {
        if let Some(id) = try_match_file(&format!("{}/{}", root, base), path_to_id) {
            return Some(id);
        }
    }
    // Walk up ancestor directories of `src_file`
    let mut cur = src_dir;
    while !cur.is_empty() {
        if let Some(id) = try_match_file(&format!("{}/{}", cur, base), path_to_id) {
            return Some(id);
        }
        if let Some(id) = try_match_file(&format!("{}/src/{}", cur, base), path_to_id) {
            return Some(id);
        }
        cur = parent_dir(cur);
    }
    if let Some(id) = try_match_file(&base, path_to_id) {
        return Some(id);
    }
    let mut other_roots: Vec<&String> = py_roots.iter().collect();
    other_roots.sort_by(|a, b| {
        common_dir_prefix_len(&src_file.path, b).cmp(&common_dir_prefix_len(&src_file.path, a))
    });
    for root in other_roots {
        if let Some(id) = try_match_file(&format!("{}/{}", root, base), path_to_id) {
            return Some(id);
        }
    }
    None
}

/// The name of a Go package where no other is given: `caddy` for `github.com/caddyserver/caddy/v2`, `yaml` for
/// `gopkg.in/yaml.v3`, `humanize` for `github.com/dustin/go-humanize`.
pub(super) fn go_package_name(path: &str) -> &str {
    let is_version = |part: &&str| part.strip_prefix('v').is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    let mut parts = path.trim_end_matches('/').rsplit('/').skip_while(is_version);
    let name = parts.next().unwrap_or(path);
    let name = name.strip_prefix("go-").unwrap_or(name);
    let end = name.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(name.len());
    &name[..end]
}

/// Behind the name of an imported package that is not of the standard library.
pub(super) const NOT_STD: &str = "!";

/// Whether `net/http` is imported as `http`, and from the standard library: the path of others starts with a host.
pub(super) fn is_std_package(path: &str, name: &str) -> bool {
    !path.split('/').next().is_some_and(|host| host.contains('.')) && go_package_name(path) == name
}

/// The folder of the package that a file imports, with the files in it.
pub(super) fn go_package_dir<'a, 'f>(
    raw_module: &str,
    go_module_path: Option<&str>,
    go_pkg_files_by_dir: &'f HashMap<&'a str, Vec<i64>>,
) -> Option<(&'f &'a str, &'f Vec<i64>)> {
    let raw = raw_module.trim().trim_matches('"').trim_end_matches('/');
    if raw.is_empty() {
        return None;
    }
    if let Some(mod_root) = go_module_path {
        if raw == mod_root {
            return go_pkg_files_by_dir.get_key_value("");
        }
        if let Some(rel) = raw.strip_prefix(&format!("{}/", mod_root)) {
            if let Some(found) = go_pkg_files_by_dir.get_key_value(rel) {
                return Some(found);
            }
        }
    }
    // Suffix fallback for multi-module Go workspaces (match longest repo dir suffix)
    let mut cur = raw;
    while let Some((_, tail)) = cur.split_once('/') {
        if let Some(found) = go_pkg_files_by_dir.get_key_value(tail) {
            return Some(found);
        }
        cur = tail;
    }
    None
}
