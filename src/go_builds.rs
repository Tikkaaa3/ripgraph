//! Go: for which builds a file is. `//go:build linux && !race` and names like `lock_windows.go` say it. Two files that are
//! never in one build declare the same names, and a call in one of them never reaches the other.

use crate::graph::IdMap;
use std::collections::HashMap;
use std::sync::RwLock;

const SYSTEMS: &[&str] = &[
    "aix", "android", "darwin", "dragonfly", "freebsd", "hurd", "illumos", "ios", "js", "linux", "nacl", "netbsd", "openbsd",
    "plan9", "solaris", "wasip1", "windows", "zos",
];

const NOT_UNIX: &[&str] = &["js", "nacl", "plan9", "wasip1", "windows", "zos"];

const PROCESSORS: &[&str] = &[
    "386", "amd64", "arm", "arm64", "loong64", "mips", "mips64", "mips64le", "mipsle", "ppc64", "ppc64le", "riscv64", "s390x",
    "sparc64", "wasm",
];

/// With more tags than this that anybody can set, two files count as ones of the same build.
const MAX_TAGS: usize = 8;

/// The condition that stands in front of the `package` line: `linux && !race`.
pub(crate) fn written_condition(head: &str) -> Option<&str> {
    head.lines().find_map(|line| line.strip_prefix("//go:build ")).map(str::trim)
}

/// The system and the processor in the name of a file: `windows` and `amd64` of `lock_windows_amd64_test.go`.
fn named_builds(path: &str) -> Vec<&str> {
    let name = path.rsplit('/').next().unwrap_or(path).split('.').next().unwrap_or("");
    let words: Vec<&str> = name.trim_end_matches("_test").split('_').skip(1).collect();
    match words[..] {
        [.., system, processor] if SYSTEMS.contains(&system) && PROCESSORS.contains(&processor) => vec![system, processor],
        [.., word] if SYSTEMS.contains(&word) || PROCESSORS.contains(&word) => vec![word],
        _ => Vec::new(),
    }
}

#[derive(Debug, PartialEq)]
enum Condition {
    Tag(String),
    Not(Box<Condition>),
    All(Vec<Condition>),
    Any(Vec<Condition>),
}

impl Condition {
    /// `None` for a text that is no condition.
    fn read(text: &str) -> Option<Self> {
        let mut rest = text;
        let read = Self::any(&mut rest)?;
        rest.trim().is_empty().then_some(read)
    }

    fn any(rest: &mut &str) -> Option<Self> {
        Self::list(rest, "||", Self::all).map(|mut parts| if parts.len() == 1 { parts.remove(0) } else { Self::Any(parts) })
    }

    fn all(rest: &mut &str) -> Option<Self> {
        Self::list(rest, "&&", Self::one).map(|mut parts| if parts.len() == 1 { parts.remove(0) } else { Self::All(parts) })
    }

    fn list(rest: &mut &str, between: &str, part: fn(&mut &str) -> Option<Self>) -> Option<Vec<Self>> {
        let mut parts = vec![part(rest)?];
        while let Some(next) = rest.trim_start().strip_prefix(between) {
            *rest = next;
            parts.push(part(rest)?);
        }
        Some(parts)
    }

    fn one(rest: &mut &str) -> Option<Self> {
        *rest = rest.trim_start();
        if let Some(next) = rest.strip_prefix('!') {
            *rest = next;
            return Some(Self::Not(Box::new(Self::one(rest)?)));
        }
        if let Some(next) = rest.strip_prefix('(') {
            *rest = next;
            let inner = Self::any(rest)?;
            *rest = rest.trim_start().strip_prefix(')')?;
            return Some(inner);
        }
        let end = rest.find(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '.')).unwrap_or(rest.len());
        let (tag, next) = rest.split_at(end);
        *rest = next;
        (!tag.is_empty()).then(|| Self::Tag(tag.to_string()))
    }

    fn holds(&self, is_set: &dyn Fn(&str) -> bool) -> bool {
        match self {
            Self::Tag(tag) => is_set(tag),
            Self::Not(part) => !part.holds(is_set),
            Self::All(parts) => parts.iter().all(|part| part.holds(is_set)),
            Self::Any(parts) => parts.iter().any(|part| part.holds(is_set)),
        }
    }

    fn tags<'c>(&'c self, tags: &mut Vec<&'c str>) {
        match self {
            Self::Tag(tag) if !tags.contains(&tag.as_str()) => tags.push(tag),
            Self::Tag(_) => {}
            Self::Not(part) => part.tags(tags),
            Self::All(parts) | Self::Any(parts) => parts.iter().for_each(|part| part.tags(tags)),
        }
    }

    /// Whether both hold in some build: it has one system, one processor and any of the other tags.
    fn fits(&self, other: &Self) -> bool {
        let mut tags = Vec::new();
        self.tags(&mut tags);
        other.tags(&mut tags);
        let is_go = |tag: &str| tag.starts_with("go1.");
        let free: Vec<&str> = tags.iter().copied().filter(|t| *t != "unix" && !is_go(t) && !SYSTEMS.contains(t) && !PROCESSORS.contains(t)).collect();
        if free.len() > MAX_TAGS {
            return true;
        }
        let systems = if tags.iter().any(|t| *t == "unix" || SYSTEMS.contains(t)) { SYSTEMS } else { &SYSTEMS[..1] };
        let processors = tags.iter().copied().filter(|t| PROCESSORS.contains(t)).chain([""]);
        for processor in processors {
            for system in systems {
                // Android is a Linux too.
                let is_system = |tag: &str| tag == *system || matches!((*system, tag), ("android", "linux") | ("illumos", "solaris") | ("ios", "darwin"));
                for set in 0..1usize << free.len() {
                    let is_set = |tag: &str| match free.iter().position(|known| *known == tag) {
                        Some(at) => set >> at & 1 == 1,
                        None => is_go(tag) || tag == processor || is_system(tag) || tag == "unix" && !NOT_UNIX.contains(system),
                    };
                    if self.holds(&is_set) && other.holds(&is_set) {
                        return true;
                    }
                }
            }
        }
        false
    }
}

/// The conditions of the Go files of a repo.
#[derive(Default)]
pub(crate) struct GoBuilds {
    /// The number of the condition, for a file that has one.
    of_file: IdMap<u32>,
    conditions: Vec<Condition>,
    fitting: RwLock<HashMap<(u32, u32), bool>>,
}

impl GoBuilds {
    /// From each file with its path and what it says itself.
    pub(crate) fn new<'f>(files: impl Iterator<Item = (i64, &'f str, Option<&'f str>)>) -> Self {
        let mut builds = Self::default();
        let mut numbers: HashMap<String, Option<u32>> = HashMap::new();
        for (file, path, written) in files {
            let mut text = named_builds(path).join(" && ");
            if let Some(written) = written {
                text = if text.is_empty() { written.to_string() } else { format!("{text} && ({written})") };
            }
            if text.is_empty() {
                continue;
            }
            let number = *numbers.entry(text).or_insert_with_key(|text| {
                builds.conditions.push(Condition::read(text)?);
                Some(builds.conditions.len() as u32 - 1)
            });
            if let Some(number) = number {
                builds.of_file.insert(file, number);
            }
        }
        builds
    }

    /// Two files of a package that declare the same name are never built together, so no build has the tags of both: the name
    /// would be declared twice. From each declared name with its package and file.
    pub(crate) fn separate<'n>(&mut self, declared: impl Iterator<Item = (u32, &'n str, i64)>) {
        let mut first: HashMap<(u32, &str), Vec<u32>> = HashMap::new();
        let fitting = self.fitting.get_mut().unwrap_or_else(|e| e.into_inner());
        for (package, name, file) in declared.filter(|(_, name, _)| !matches!(*name, "init" | "_")) {
            let Some(&own) = self.of_file.get(&file) else { continue };
            let others = first.entry((package, name)).or_default();
            fitting.extend(others.iter().filter(|other| **other != own).map(|&other| ((own.min(other), own.max(other)), false)));
            if !others.contains(&own) {
                others.push(own);
            }
        }
    }

    /// Whether some build has both files.
    pub(crate) fn has_both(&self, a: i64, b: i64) -> bool {
        let (Some(&a), Some(&b)) = (self.of_file.get(&a), self.of_file.get(&b)) else { return true };
        if a == b {
            return true;
        }
        let pair = (a.min(b), a.max(b));
        if let Some(known) = self.fitting.read().unwrap_or_else(|e| e.into_inner()).get(&pair) {
            return *known;
        }
        let fits = self.conditions[a as usize].fits(&self.conditions[b as usize]);
        self.fitting.write().unwrap_or_else(|e| e.into_inner()).insert(pair, fits);
        fits
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_of_one_build() {
        let files = [
            ("any.go", ""),
            ("a.go", "!other"),
            ("b.go", "other"),
            ("c.go", "!other && !third"),
            ("third.go", "third"),
            ("lock_windows.go", ""),
            ("lock_unix.go", "!windows && !plan9"),
            ("lock_unix_test.go", "unix"),
            ("lock_linux_amd64_test.go", ""),
            ("lock_arm64.go", ""),
            ("phone.go", "android"),
            ("linux.go", ""),
            ("new.go", "go1.22 && (linux || darwin)"),
            ("old.go", "!go1.22"),
            ("broken.go", "linux &&"),
        ];
        let mut builds = GoBuilds::new(files.iter().enumerate().map(|(at, (path, written))| (at as i64, *path, Some(*written).filter(|w| !w.is_empty()))));
        let id = |name: &str| files.iter().position(|(path, _)| *path == name).unwrap() as i64;
        let both = |builds: &GoBuilds, a: &str, b: &str| {
            assert_eq!(builds.has_both(id(a), id(b)), builds.has_both(id(b), id(a)), "{a} {b}");
            builds.has_both(id(a), id(b))
        };
        for (a, b) in [
            ("any.go", "b.go"),
            ("a.go", "a.go"),
            ("a.go", "c.go"),
            ("b.go", "lock_windows.go"),
            ("lock_unix.go", "lock_unix_test.go"),
            ("lock_unix.go", "lock_linux_amd64_test.go"),
            ("lock_windows.go", "lock_arm64.go"),
            ("phone.go", "lock_linux_amd64_test.go"),
            ("linux.go", "lock_windows.go"),
            ("new.go", "lock_unix.go"),
            ("broken.go", "lock_windows.go"),
        ] {
            assert!(both(&builds, a, b), "{a} {b}");
        }
        assert!(both(&builds, "b.go", "third.go"));
        builds.separate([(1, "New", id("b.go")), (1, "init", id("b.go")), (2, "New", id("new.go")), (1, "New", id("third.go")), (1, "init", id("lock_arm64.go"))].into_iter());
        assert!(builds.has_both(id("b.go"), id("new.go")) && builds.has_both(id("b.go"), id("lock_arm64.go")));
        for (a, b) in [
            ("b.go", "third.go"),
            ("a.go", "b.go"),
            ("b.go", "c.go"),
            ("lock_windows.go", "lock_unix.go"),
            ("lock_windows.go", "lock_unix_test.go"),
            ("lock_arm64.go", "lock_linux_amd64_test.go"),
            ("new.go", "lock_windows.go"),
            ("new.go", "old.go"),
        ] {
            assert!(!both(&builds, a, b), "{a} {b}");
        }
    }

    #[test]
    fn the_condition_stands_in_front_of_the_package() {
        assert_eq!(written_condition("// Copyright\n\n//go:build linux && !race\r\n\n"), Some("linux && !race"));
        assert_eq!(written_condition("// see //go:build linux\n"), None);
    }
}
