//! Where the text of the repository names something. The index knows calls and references, but code is also used where no
//! parser sees it: by its name in a string, in a template, in a build script. `dead` looks here before it says that
//! nothing uses a symbol.

use crate::model::{FastMap, FastSet, FileRecord, Language};
use rayon::prelude::*;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// The lines of one file that name something.
pub(crate) struct Mention {
    /// None: the index does not have the file.
    pub file_id: Option<i64>,
    pub lines: Vec<usize>,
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

/// The code that the index does not have, also because a file is too large for it.
fn other_code(repo_root: &Path, indexed: &HashMap<i64, FileRecord>) -> Vec<PathBuf> {
    let indexed: FastSet<&str> = indexed.values().map(|f| f.path.as_str()).collect();
    let root = repo_root.to_path_buf();
    let walk = ignore::WalkBuilder::new(repo_root).hidden(false).filter_entry(move |entry| !crate::git::walk_skips(&root, entry)).build();
    let files = walk.flatten().filter(|entry| entry.file_type().is_some_and(|t| t.is_file())).map(|entry| entry.into_path());
    files
        .filter(|path| {
            let path = path.strip_prefix(repo_root).unwrap_or(path).to_string_lossy().replace('\\', "/");
            is_other_code(&path) && !indexed.contains(path.as_str())
        })
        .collect()
}

/// The part of a line that is no comment.
fn without_comment(line: &str, language: Language) -> &str {
    let text = line.trim_start();
    match language {
        Language::Markdown | Language::Unknown => line,
        Language::Python | Language::Ruby | Language::Shell | Language::PowerShell if text.starts_with('#') => "",
        Language::Python | Language::Ruby | Language::Shell | Language::PowerShell => line.split(" # ").next().unwrap_or(line),
        _ if text.starts_with("/*") => text.split_once("*/").map_or("", |(_, code)| code),
        // The middle of a block comment. `*p = f;` is code.
        _ if text.starts_with("* ") || text.starts_with("*/") || text == "*" => "",
        _ => line.split("//").next().unwrap_or(line),
    }
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// The names of `words` in a line. A name can also start with a mark (`$emit`, `#run`) or end with one (`valid?`).
fn words_in(code: &str, words: &FastMap<&str, usize>, mut found: impl FnMut(usize)) {
    let bytes = code.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        if !is_word(bytes[at]) {
            at += 1;
            continue;
        }
        let start = at;
        while at < bytes.len() && is_word(bytes[at]) {
            at += 1;
        }
        let mut look_up = |from: usize, to: usize| {
            if let Some(&name) = words.get(&code[from..to]) {
                found(name);
            }
        };
        look_up(start, at);
        if start > 0 && matches!(bytes[start - 1], b'$' | b'#') {
            look_up(start - 1, at);
        }
        if matches!(bytes.get(at), Some(b'?' | b'!')) {
            look_up(start, at + 1);
        }
    }
}

/// How the code writes the name: Ruby's `name=` is `x.name = 1`.
fn written(name: &str) -> &str {
    name.strip_suffix('=').filter(|name| !name.is_empty()).unwrap_or(name)
}

pub(crate) struct Mentions<'n>(FastMap<&'n str, Vec<Mention>>);

impl Mentions<'_> {
    pub(crate) fn of(&self, name: &str) -> &[Mention] {
        self.0.get(written(name)).map_or(&[], |mentions| mentions)
    }
}

/// Where the code of the repository has each of `names`, comments left out.
pub(crate) fn find<'n>(repo_root: &Path, names: &'n [String], indexed: &HashMap<i64, FileRecord>) -> Mentions<'n> {
    let mut texts: Vec<&str> = names.iter().map(|name| written(name)).collect();
    texts.sort_unstable();
    texts.dedup();
    if texts.is_empty() {
        return Mentions(FastMap::default());
    }
    let is_plain = |text: &str| text.strip_prefix(['$', '#']).unwrap_or(text).trim_end_matches(['?', '!']).bytes().all(is_word);
    let (plain, others): (Vec<_>, Vec<_>) = texts.iter().enumerate().map(|(i, text)| (*text, i)).partition(|(text, _)| is_plain(text));
    let words: FastMap<&str, usize> = plain.into_iter().collect();

    let mut files: Vec<(Option<i64>, PathBuf, Language)> =
        indexed.values().filter(|f| f.language.is_code()).map(|f| (Some(f.id), repo_root.join(&f.path), f.language)).collect();
    files.extend(other_code(repo_root, indexed).into_iter().map(|path| (None, path, Language::Unknown)));
    let mentions: Vec<Vec<(usize, Mention)>> = files
        .par_iter()
        .map(|(file_id, path, language)| {
            let bytes = std::fs::read(path).unwrap_or_default();
            let mut lines: FastMap<usize, Vec<usize>> = FastMap::default();
            for (at, line) in String::from_utf8_lossy(&bytes).lines().enumerate() {
                let code = without_comment(line, *language);
                words_in(code, &words, |name| lines.entry(name).or_default().push(at + 1));
                for &(_, name) in others.iter().filter(|(text, _)| code.contains(text)) {
                    lines.entry(name).or_default().push(at + 1);
                }
            }
            lines.into_iter().map(|(name, lines)| (name, Mention { file_id: *file_id, lines })).collect()
        })
        .collect();
    let mut by_text: FastMap<&str, Vec<Mention>> = FastMap::default();
    for (text, mention) in mentions.into_iter().flatten() {
        by_text.entry(texts[text]).or_default().push(mention);
    }
    Mentions(by_text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(code: &str, names: &[&str]) -> Vec<String> {
        let words: FastMap<&str, usize> = names.iter().enumerate().map(|(i, n)| (*n, i)).collect();
        let mut out = Vec::new();
        words_in(code, &words, |i| out.push(names[i].to_string()));
        out
    }

    #[test]
    fn a_name_is_a_whole_word_with_its_mark() {
        assert_eq!(found("run(rerun, run_all)", &["run"]), ["run"]);
        assert_eq!(found("this.#run() || $emit(x)", &["#run", "$emit", "emit"]), ["#run", "emit", "$emit"]);
        assert_eq!(found("return if valid? && !valid", &["valid?", "valid"]), ["valid", "valid?", "valid"]);
    }

    #[test]
    fn two_names_can_be_written_alike() {
        let dir = std::env::temp_dir().join(format!("ripgraph-mentions-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("page.erb"), "<% user.name = 'x' %>\n").unwrap();
        let names = ["name".to_string(), "name=".to_string(), "age=".to_string()];
        let mentions = find(&dir, &names, &HashMap::new());
        std::fs::remove_dir_all(&dir).unwrap();
        let lines = |name: &str| mentions.of(name).iter().flat_map(|m| m.lines.clone()).collect::<Vec<_>>();
        assert_eq!((lines("name"), lines("name="), lines("age=")), (vec![1], vec![1], vec![]));
    }

    #[test]
    fn comments_name_nothing() {
        let code = |line, language| without_comment(line, language);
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
    fn other_code_is_no_text_and_no_data() {
        for path in ["web/App.vue", "build.gradle.kts", "app/src/main/AndroidManifest.xml", "app/res/layout/main.xml", "big.js"] {
            assert!(is_other_code(path), "{path}");
        }
        for path in ["README.md", "docs/a.txt", "data.json", "changes.xml", "style.css", "LICENSE"] {
            assert!(!is_other_code(path), "{path}");
        }
    }
}
