//! Files the index leaves out: too large, or the parser could not read them. Their calls are
//! unknown, so the index keeps which names each one calls. An answer about such a name must not
//! claim that it lists every caller.

use crate::model::{Language, SkipReason};
use std::io::Read;
use std::path::Path;

/// Bytes read from one skipped file. Larger files are data, not hand-written callers.
const MAX_READ: u64 = 32 << 20;
const MAX_NAMES: usize = 100_000;
/// Average line length above which a file counts as minified: its names are mangled.
const MINIFIED_LINE: usize = 1_000;

pub(crate) struct SkippedFile {
    pub path: String,
    pub language: Language,
    pub reason: SkipReason,
    pub size: i64,
    pub mtime_ns: i64,
    /// Sorted hashes of the names it calls; `None` keeps the stored ones (unchanged file).
    pub names: Option<Vec<u32>>,
}

/// Whether a skipped file is recorded: its text exists and may hold calls. An unreadable file is
/// retried on the next index instead.
pub(crate) fn is_recorded(reason: SkipReason) -> bool {
    !matches!(reason, SkipReason::UnsupportedExtension | SkipReason::ReadError)
}

const FNV_START: u32 = 0x811c_9dc5;

fn fnv(h: u32, b: u8) -> u32 {
    (h ^ b as u32).wrapping_mul(0x0100_0193)
}

pub(crate) fn name_hash(name: &str) -> u32 {
    name.bytes().fold(FNV_START, fnv)
}

/// Hashes of the names a source file calls, read as a stream so a huge file costs no memory.
/// Errs on the side of too many: a name in a comment or string counts too.
pub(crate) fn called_names(path: &Path, language: Language) -> Vec<u32> {
    match std::fs::File::open(path) {
        Ok(f) => names_in(f.take(MAX_READ), language),
        Err(_) => Vec::new(),
    }
}

fn names_in(mut src: impl Read, language: Language) -> Vec<u32> {
    use Language::*;
    if matches!(language, PowerShell | Shell | Sql | Markdown | Unknown) {
        return Vec::new();
    }
    let js = matches!(language, TypeScript | Tsx | JavaScript);
    let trailing_block = matches!(language, Kotlin | Swift);
    // Ruby calls need no parentheses, so every name may be one.
    let any_name = language == Ruby;

    let mut names: std::collections::HashSet<u32> = std::collections::HashSet::new();
    let (mut bytes, mut lines) = (0usize, 1usize);
    let (mut hash, mut in_name) = (FNV_START, false);
    // The last finished name, while only spaces followed it.
    let mut last: Option<u32> = None;
    let mut adjacent = false;
    let mut tag = false;
    let mut prev = b' ';
    let mut buf = [0u8; 16 * 1024];
    loop {
        let n = match src.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        bytes += n;
        for &b in &buf[..n] {
            let part = b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80 || (js && b == b'$');
            if part {
                if !in_name {
                    in_name = true;
                    hash = FNV_START;
                    tag = js && prev == b'<';
                }
                hash = fnv(hash, b);
            } else {
                if in_name {
                    in_name = false;
                    last = Some(hash);
                    adjacent = true;
                    if any_name || tag {
                        names.insert(hash);
                    }
                }
                if let Some(h) = last {
                    let called = match b {
                        b'(' => true,
                        b'<' | b'!' | b'?' | b'`' => adjacent,
                        b'{' => trailing_block,
                        _ => false,
                    };
                    if called {
                        names.insert(h);
                        if any_name && matches!(b, b'!' | b'?') {
                            names.insert(fnv(h, b));
                        }
                    }
                    if b == b' ' || b == b'\t' {
                        adjacent = false;
                    } else {
                        last = None;
                    }
                }
                lines += usize::from(b == b'\n');
            }
            prev = b;
        }
        if names.len() > MAX_NAMES {
            break;
        }
    }
    if bytes / lines > MINIFIED_LINE {
        return Vec::new();
    }
    let mut out: Vec<u32> = names.into_iter().collect();
    out.sort_unstable();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn calls(src: &str, language: Language, name: &str) -> bool {
        names_in(src.as_bytes(), language).binary_search(&name_hash(name)).is_ok()
    }

    #[test]
    fn finds_called_names_only() {
        let ts = "import { a } from './a';\nconst x = a.run (1);\nmake<T>(2);\nreturn <View n={x} />;\nother.name = 3;\n";
        for name in ["run", "make", "View"] {
            assert!(calls(ts, Language::Tsx, name), "{name}");
        }
        for name in ["import", "name", "x", "ru", "un"] {
            assert!(!calls(ts, Language::Tsx, name), "{name}");
        }
        assert!(calls("fun f() { items.each { it } }\n", Language::Kotlin, "each"));
        assert!(!calls("func f() { if ok { g() } }\n", Language::Go, "ok"));
        assert!(calls("def f\n  user.valid?\n  save\nend\n", Language::Ruby, "valid?"));
        assert!(calls("def f\n  user.valid?\n  save\nend\n", Language::Ruby, "save"));
    }

    #[test]
    fn a_name_cut_by_the_read_buffer_is_whole() {
        let src = format!("{}\nlongCallName(1);\n", "// pad\n".repeat(2340));
        assert!(src.len() > 16 * 1024);
        for cut in 0..14 {
            let src = format!("{}{}", " ".repeat(cut), src);
            assert!(calls(&src, Language::JavaScript, "longCallName"), "{cut}");
        }
    }

    #[test]
    fn a_minified_file_names_nothing() {
        assert!(names_in("a(b);".repeat(1000).as_bytes(), Language::JavaScript).is_empty());
    }
}
