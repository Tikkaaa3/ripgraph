//! Programs whose file has no ending (`exe/rubocop`, `scripts/build`): their first line names the language.

use crate::model::Language;
use std::io::Read;
use std::path::Path;

/// Can the file of this path be such a program? Only then it is opened. Not with an ending, and not
/// `LICENSE`, `Makefile`, `Gemfile` or `Kconfig`: without those, Linux has 1,600 files to open and not 7,000.
pub(crate) fn may_be(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    !name.contains('.')
        && name.contains(char::is_lowercase)
        && !(name.starts_with(char::is_uppercase) && name.contains("file"))
        && !name.starts_with("Kconfig")
        && !name.starts_with("Kbuild")
        && !matches!(name, "makefile" | "dockerfile")
}

/// The language of a text that starts with `#!/usr/bin/ruby` or `#!/usr/bin/env -S python3 -u`.
pub(crate) fn language(text: &[u8]) -> Language {
    let Some(line) = text.strip_prefix(b"#!") else { return Language::Unknown };
    let line = String::from_utf8_lossy(line.split(|b| *b == b'\n').next().unwrap_or(line));
    let name = |path: &'_ str| path.rsplit('/').next().unwrap_or(path).to_owned();
    let mut words = line.split_whitespace();
    let mut program = words.next().map(name).unwrap_or_default();
    if program == "env" {
        program = words.find(|word| !word.starts_with('-') && !word.contains('=')).map(name).unwrap_or_default();
    }
    match program.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.') {
        "python" => Language::Python,
        "ruby" => Language::Ruby,
        "node" | "nodejs" => Language::JavaScript,
        "php" => Language::Php,
        _ => Language::Unknown,
    }
}

/// `language` of a file, which is only opened when its name `may_be` one of a program.
pub(crate) fn language_of_file(path: &Path) -> std::io::Result<Language> {
    if !path.file_name().and_then(|name| name.to_str()).is_some_and(may_be) {
        return Ok(Language::Unknown);
    }
    // No system reads a longer first line.
    let mut start = [0; 256];
    let read = std::fs::File::open(path)?.read(&mut start)?;
    Ok(language(&start[..read]))
}

#[test]
fn the_first_line_names_the_language() {
    for (line, language_of) in [
        ("#!/usr/bin/env ruby\nputs 1\n", Language::Ruby),
        ("#!/usr/bin/ruby2.7 -w", Language::Ruby),
        ("#! /usr/bin/env python3\r\n", Language::Python),
        ("#!/usr/bin/env -S PYTHONPATH=lib/ python3.12 -u\n", Language::Python),
        ("#!/usr/bin/env node\n", Language::JavaScript),
        ("#!/usr/bin/php\n", Language::Php),
        ("#!/bin/sh\nexec ruby -x \"$0\"\n", Language::Unknown),
        ("#!/usr/bin/env bash\n# python\n", Language::Unknown),
        ("#!/opt/python/run\n", Language::Unknown),
        ("#!/usr/bin/env", Language::Unknown),
        ("#!", Language::Unknown),
        ("# ruby\n", Language::Unknown),
        ("", Language::Unknown),
    ] {
        assert_eq!(language(line.as_bytes()), language_of, "{line}");
    }
}

#[test]
fn well_known_names_are_not_opened() {
    for path in ["exe/rubocop", "build", "a.d/check-commits", "bin/2to3", "scripts/profile", "Bootstrap"] {
        assert!(may_be(path), "{path}");
    }
    for path in ["LICENSE", "MIT-LICENSE", "a/Makefile", "Dockerfile-dev", "Gemfile", "Kconfig", "drivers/Kbuild", ".gitignore", "bin/run.sh", "a.d/x.py", "makefile", ""] {
        assert!(!may_be(path), "{path}");
    }
}
