//! Where the text of the repository names something. The index knows calls and references, but code is also used where no
//! parser sees it: by its name in a string, in a template, in a build script. `dead` looks here before it says that
//! nothing uses a symbol.

use crate::model::{FastMap, FastSet, FileRecord, Language, Symbol};
use memchr::memmem;
use rayon::prelude::*;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// A file that names something.
struct Mention<'f> {
    /// None: the index does not have the file.
    file: Option<&'f FileRecord>,
    /// The lines define something of that name. Uses in the same file are a mention of their own.
    defines: bool,
    first_line: usize,
    last_line: usize,
}

/// The lines of a symbol.
pub(crate) struct Definition {
    pub(crate) name: String,
    pub(crate) file_id: i64,
    pub(crate) first_line: usize,
    pub(crate) last_line: usize,
}

/// Files that ripgraph has no parser for, but whose code can use that of the others: templates, build scripts, and the
/// languages that are mixed with C, Java or Ruby.
const OTHER_CODE: [&str; 56] = [
    "astro", "asm", "axaml", "cshtml", "def", "ejs", "erb", "fs", "ftl", "gemspec", "gohtml", "gotmpl", "gradle", "groovy",
    "haml", "handlebars", "hbs", "htm", "html", "inc", "inl", "ipp", "j2", "jade", "jbuilder", "jinja", "jinja2", "jsp",
    "kts", "l", "latte", "liquid", "lua", "m", "mm", "mustache", "njk", "podspec", "pug", "pxd", "pyx", "qml", "rake",
    "razor", "ru", "s", "scala", "slim", "storyboard", "svelte", "tmpl", "tpl", "twig", "vue", "xaml", "xib",
];

fn is_other_code(path: &str) -> bool {
    let ending = path.rsplit_once('.').map_or("", |(_, ending)| ending).to_ascii_lowercase();
    // Android names classes and functions in its XML files, Java finds services by the class names in `META-INF`.
    let is_named_in = path.contains("META-INF/") || ending == "xml" && (path.contains("/res/") || path.ends_with("AndroidManifest.xml"));
    OTHER_CODE.contains(&ending.as_str()) || is_named_in || Language::from_extension(&ending).is_code()
}

/// The same for what a C file can include, like the table `commands.def`.
fn is_included_in_c(path: &str) -> bool {
    let ending = path.rsplit_once('.').map_or("", |(_, ending)| ending).to_ascii_lowercase();
    matches!(ending.as_str(), "def" | "inc" | "inl" | "ipp" | "l" | "m" | "mm" | "s" | "tbl" | "y") || Language::from_extension(&ending).is_c()
}

/// The code of a kind that the index does not have, also because a file is too large for it.
fn other_code(repo_root: &Path, indexed: &FastSet<&str>, is_code: impl Fn(&str) -> bool + Sync) -> Vec<PathBuf> {
    let is_wanted = |entry: &ignore::DirEntry| {
        let path = entry.path().strip_prefix(repo_root).unwrap_or(entry.path()).to_string_lossy().replace('\\', "/");
        entry.file_type().is_some_and(|t| t.is_file()) && is_code(&path) && !indexed.contains(path.as_str())
    };
    let root = repo_root.to_path_buf();
    let walk = ignore::WalkBuilder::new(repo_root).hidden(false).filter_entry(move |entry| !crate::git::walk_skips(&root, entry)).build_parallel();
    let (found, files) = std::sync::mpsc::channel();
    walk.run(|| {
        let found = found.clone();
        Box::new(move |entry| {
            if let Ok(entry) = entry {
                if is_wanted(&entry) {
                    let _ = found.send(entry.into_path());
                }
            }
            ignore::WalkState::Continue
        })
    });
    drop(found);
    files.into_iter().collect()
}

pub(crate) fn is_test_file(file: &FileRecord) -> bool {
    let path = file.path.to_ascii_lowercase();
    file.is_test || path.starts_with("testing/") || path.contains("/testing/")
}

fn before_mark<'a>(line: &'a [u8], mark: &[u8]) -> &'a [u8] {
    memmem::find(line, mark).map_or(line, |at| &line[..at])
}

/// The part of a line that is no comment.
fn without_comment(line: &[u8], language: Language) -> &[u8] {
    let text = line.trim_ascii_start();
    match language {
        Language::Markdown | Language::Unknown => line,
        Language::Python | Language::Ruby | Language::Shell | Language::PowerShell if text.starts_with(b"#") => b"",
        Language::Python | Language::Ruby | Language::Shell | Language::PowerShell => before_mark(line, b" # "),
        _ if text.starts_with(b"/*") => memmem::find(text, b"*/").map_or(b"", |at| &text[at + 2..]),
        // The middle of a block comment. `*p = f;` is code.
        _ if text.starts_with(b"* ") || text.starts_with(b"*/") || text == b"*" => b"",
        _ => before_mark(line, b"//"),
    }
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// The names of `words` in a line. A name can also start with a mark (`$emit`, `#run`) or end with one (`valid?`).
fn words_in(code: &[u8], words: &FastMap<&[u8], usize>, mut found: impl FnMut(usize)) {
    let mut at = 0;
    while at < code.len() {
        if !is_word(code[at]) {
            at += 1;
            continue;
        }
        let start = at;
        while at < code.len() && is_word(code[at]) {
            at += 1;
        }
        let mut look_up = |from: usize, to: usize| {
            if let Some(&name) = words.get(&code[from..to]) {
                found(name);
            }
        };
        look_up(start, at);
        if start > 0 && matches!(code[start - 1], b'$' | b'#') {
            look_up(start - 1, at);
        }
        if matches!(code.get(at), Some(b'?' | b'!')) {
            look_up(start, at + 1);
        }
    }
}

/// How the code writes the name: Ruby's `name=` is `x.name = 1`.
fn written(name: &str) -> &str {
    name.strip_suffix('=').filter(|name| !name.is_empty()).unwrap_or(name)
}

pub(crate) struct Mentions<'n>(FastMap<&'n str, Vec<Mention<'n>>>);

impl Mentions<'_> {
    /// The files that name the symbol outside of its own lines, with `uses_only` not counting those that only define
    /// another one of that name. None: a file that the index does not have.
    pub(crate) fn files_of<'a>(&'a self, symbol: &'a Symbol, uses_only: bool) -> impl Iterator<Item = Option<&'a FileRecord>> {
        let mentions = self.0.get(written(&symbol.name)).map_or(&[][..], |mentions| mentions);
        let counts = move |m: &&Mention| {
            let is_own = m.file.is_some_and(|f| f.id == symbol.file_id);
            let outside = !is_own || m.first_line < symbol.start_line || m.last_line > symbol.end_line;
            outside && !(uses_only && m.defines)
        };
        mentions.iter().filter(counts).map(|m| m.file)
    }
}

/// Where the code of the repository has each of `names`, comments left out. A name that two files outside of tests use is
/// used, whichever file its symbol is in, so the others are left out. `definitions` are told apart from uses.
pub(crate) fn find<'n>(
    repo_root: &Path,
    names: &'n [String],
    indexed: &'n HashMap<i64, FileRecord>,
    definitions: &[Definition],
) -> Mentions<'n> {
    let mut texts: Vec<&str> = names.iter().map(|name| written(name)).collect();
    texts.sort_unstable();
    texts.dedup();
    if texts.is_empty() {
        return Mentions(FastMap::default());
    }
    let users: Vec<AtomicUsize> = texts.iter().map(|_| AtomicUsize::new(0)).collect();
    let is_plain = |text: &str| text.strip_prefix(['$', '#']).unwrap_or(text).trim_end_matches(['?', '!']).bytes().all(is_word);
    let (plain, others): (Vec<_>, Vec<_>) = texts.iter().enumerate().map(|(i, text)| (text.as_bytes(), i)).partition(|(_, i)| is_plain(texts[*i]));
    let words: FastMap<&[u8], usize> = plain.into_iter().collect();
    let others: Vec<(memmem::Finder, usize)> = others.into_iter().map(|(text, i)| (memmem::Finder::new(text), i)).collect();
    let mut defined: FastMap<i64, Vec<(usize, &Definition)>> = FastMap::default();
    for definition in definitions {
        if let Ok(name) = texts.binary_search(&written(&definition.name)) {
            defined.entry(definition.file_id).or_default().push((name, definition));
        }
    }

    let mut files: Vec<(Option<&FileRecord>, PathBuf, Language)> =
        indexed.values().filter(|f| f.language.is_code()).map(|f| (Some(f), repo_root.join(&f.path), f.language)).collect();
    let known: FastSet<&str> = indexed.values().map(|f| f.path.as_str()).collect();
    files.extend(other_code(repo_root, &known, is_other_code).into_iter().map(|path| (None, path, Language::Unknown)));
    let mentions: Vec<Vec<(usize, Mention)>> = files
        .par_iter()
        .map(|(file, path, language)| {
            let is_test = file.is_some_and(is_test_file);
            let bytes = std::fs::read(path).unwrap_or_default();
            let others: Vec<_> = others.iter().filter(|(text, _)| text.find(&bytes).is_some()).collect();
            let mut definitions = file.and_then(|f| defined.get(&f.id)).cloned().unwrap_or_default();
            let mut found: FastMap<(usize, bool), Mention> = FastMap::default();
            for (line, text) in (1..).zip(bytes.split(|b| *b == b'\n')) {
                let code = without_comment(text, *language);
                let mut add = |name: usize| {
                    // A definition has its name once, before all that it contains.
                    let definition = definitions.iter().position(|(n, d)| *n == name && (d.first_line..=d.last_line).contains(&line));
                    let defines = definition.map(|i| definitions.swap_remove(i)).is_some();
                    match found.get_mut(&(name, defines)) {
                        Some(mention) => mention.last_line = line,
                        None if !defines && users[name].load(Ordering::Relaxed) >= 2 => {}
                        None => {
                            users[name].fetch_add((!is_test && !defines) as usize, Ordering::Relaxed);
                            found.insert((name, defines), Mention { file: *file, defines, first_line: line, last_line: line });
                        }
                    }
                };
                words_in(code, &words, &mut add);
                others.iter().filter(|(text, _)| text.find(code).is_some()).for_each(|(_, name)| add(*name));
            }
            found.into_iter().map(|((name, _), mention)| (name, mention)).collect()
        })
        .collect();
    let mut by_text: FastMap<&str, Vec<Mention>> = FastMap::default();
    for (text, mention) in mentions.into_iter().flatten() {
        by_text.entry(texts[text]).or_default().push(mention);
    }
    Mentions(by_text)
}

/// Blanks out the comments and the strings of C code. The lines stay.
fn blank_c_texts(code: &mut [u8]) {
    let mut at = 0;
    while at < code.len() {
        let from = at;
        let end_of = |mark: &[u8]| memmem::find(&code[from + 1..], mark).map_or(code.len(), |end| from + 1 + end);
        let to = match (code[at], code.get(at + 1)) {
            (b'/', Some(b'/')) => end_of(b"\n"),
            (b'/', Some(b'*')) => memmem::find(&code[at + 2..], b"*/").map_or(code.len(), |end| at + 4 + end),
            (b'"', _) => {
                let mut to = at + 1;
                while to < code.len() && !matches!(code[to], b'"' | b'\n') {
                    to += 1 + usize::from(code[to] == b'\\' && code.get(to + 1) != Some(&b'\n'));
                }
                code.len().min(to + usize::from(code.get(to) == Some(&b'"')))
            }
            // `'"'` is no start of a string, and `1'000` has no character.
            (b'\'', Some(b'\\')) => code.len().min(memmem::find(&code[code.len().min(at + 3)..], b"'").map_or(at + 1, |end| at + 4 + end)),
            (b'\'', _) if code.get(at + 2) == Some(&b'\'') => at + 3,
            _ => {
                at += 1;
                continue;
            }
        };
        code[from..to].iter_mut().filter(|b| **b != b'\n').for_each(|b| *b = b' ');
        at = to;
    }
}

/// The code of a C file without its comments and the text of its strings.
pub(crate) fn c_code(path: &Path) -> Vec<u8> {
    let mut code = std::fs::read(path).unwrap_or_default();
    blank_c_texts(&mut code);
    code
}

/// The uses of these C macros, with the macro whose body has them, if they are in one. A test like `#ifdef NAME` is no use.
/// `indexed`: the C files that the index has.
pub(crate) fn macro_uses(repo_root: &Path, names: &[String], indexed: &FastSet<&str>) -> Vec<(String, Option<String>)> {
    let words: FastMap<&[u8], usize> = names.iter().enumerate().map(|(i, name)| (name.as_bytes(), i)).collect();
    let mut files = other_code(repo_root, indexed, is_included_in_c);
    files.extend(indexed.iter().map(|path| repo_root.join(path)));
    let uses_in = |path: &PathBuf| {
        // A file that cannot be read may use them all. With `--global` the index is not in the repository.
        let Ok(mut bytes) = std::fs::read(path) else { return names.iter().map(|name| (name.clone(), None)).collect() };
        let (mut found, mut define, mut is_test, mut goes_on) = (Vec::new(), None, false, false);
        if names.iter().all(|name| memmem::find(&bytes, name.as_bytes()).is_none()) {
            return found;
        }
        blank_c_texts(&mut bytes);
        for line in bytes.split(|b| *b == b'\n') {
            let mut code = line;
            if !goes_on {
                let directive = line.trim_ascii().strip_prefix(b"#").map(|rest| rest.trim_ascii_start());
                let defined = directive.and_then(|rest| rest.strip_prefix(b"define")).map(|rest| rest.trim_ascii_start());
                is_test = directive.is_some() && defined.is_none();
                define = defined.map(|rest| {
                    let (name, body) = rest.split_at(rest.iter().position(|b| !is_word(*b)).unwrap_or(rest.len()));
                    code = body;
                    String::from_utf8_lossy(name).into_owned()
                });
            }
            goes_on = line.trim_ascii_end().ends_with(b"\\");
            if !is_test {
                words_in(code, &words, |name| found.push((names[name].clone(), define.clone())));
            }
        }
        found
    };
    files.par_iter().flat_map_iter(uses_in).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(code: &str, names: &[&str]) -> Vec<String> {
        let words: FastMap<&[u8], usize> = names.iter().enumerate().map(|(i, n)| (n.as_bytes(), i)).collect();
        let mut out = Vec::new();
        words_in(code.as_bytes(), &words, |i| out.push(names[i].to_string()));
        out
    }

    #[test]
    fn a_name_is_a_whole_word_with_its_mark() {
        assert_eq!(found("run(rerun, run_all)", &["run"]), ["run"]);
        assert_eq!(found("this.#run() || $emit(x)", &["#run", "$emit", "emit"]), ["#run", "emit", "$emit"]);
        assert_eq!(found("return if valid? && !valid", &["valid?", "valid"]), ["valid", "valid?", "valid"]);
    }

    #[test]
    fn a_c_text_names_nothing() {
        let code = |text: &str| {
            let mut bytes = text.as_bytes().to_vec();
            blank_c_texts(&mut bytes);
            String::from_utf8(bytes).unwrap().split_whitespace().collect::<Vec<_>>().join(" ")
        };
        assert_eq!(code("f(\"RUN \\\" RUN\"); // RUN\ng(); /* RUN\nRUN */ h();"), "f( ); g(); h();");
        assert_eq!(code("f('\"', RUN, '\\'','\"', RUN2, 1'000, RUN3, \"\");"), "f( , RUN, , , RUN2, 1'000, RUN3, );");
        assert_eq!(code("f(\"never closed\nRUN();"), "f( RUN();");
    }

    #[test]
    fn two_names_can_be_written_alike() {
        let dir = std::env::temp_dir().join(format!("ripgraph-mentions-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("page.erb"), "<% user.name = 'x' %>\n").unwrap();
        let names = ["name".to_string(), "name=".to_string(), "age=".to_string()];
        let none = HashMap::new();
        let mentions = find(&dir, &names, &none, &[]);
        std::fs::remove_dir_all(&dir).unwrap();
        let lines = |name: &str| mentions.0.get(written(name)).map_or(0, |m| m[0].first_line);
        assert_eq!((lines("name"), lines("name="), lines("age=")), (1, 1, 0));
    }

    #[test]
    fn comments_name_nothing() {
        let code = |line: &'static str, language| std::str::from_utf8(without_comment(line.as_bytes(), language)).unwrap();
        assert_eq!(code("x = f() # calls g", Language::Python), "x = f()");
        assert_eq!(code("  # g", Language::Ruby), "");
        assert_eq!(code("puts \"#{g}\"", Language::Ruby), "puts \"#{g}\"");
        assert_eq!(code("  * {@link g}", Language::Java), "");
        assert_eq!(code("  *p = g;", Language::C), "  *p = g;");
        assert_eq!(code("/* why */ g();", Language::C), " g();");
        assert_eq!(code("f(); // g", Language::Rust), "f(); ");
        assert_eq!(code("<a href=\"http://x\">{{ g }}</a>", Language::Unknown), "<a href=\"http://x\">{{ g }}</a>");
    }

    #[test]
    fn a_table_is_included_in_c() {
        for (path, expected) in [("src/commands.def", true), ("src/big.c", true), ("src/scan.l", true), ("docs/macros.md", false), ("src/app.py", false)] {
            assert_eq!(is_included_in_c(path), expected, "{path}");
        }
    }

    #[test]
    fn other_code_is_no_text_and_no_data() {
        for path in ["web/App.vue", "build.gradle.kts", "app/src/main/AndroidManifest.xml", "app/res/layout/main.xml", "big.js"] {
            assert!(is_other_code(path), "{path}");
        }
        for path in ["README.md", "docs/a.txt", "data.json", "changes.xml", "style.css", "LICENSE"] {
            assert!(!is_other_code(path), "{path}");
        }
    }
}
