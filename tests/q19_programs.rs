//! Q19: programs whose file has no ending (`exe/rubocop`). Their first line names the language.

use ripgraph::model::EdgeKind;
use ripgraph::store::GraphStore;
use ripgraph::{index_repo, sync_files};
use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

fn write(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// The files of the index, and its calls as `from:line file:name`.
fn graph(root: &Path) -> (Vec<String>, Vec<String>) {
    let store = GraphStore::open(root).unwrap();
    let (files, symbols) = (store.all_files().unwrap(), store.all_symbols().unwrap());
    let path = |id| &files.iter().find(|f| f.id == id).unwrap().path;
    let calls = store.all_edges().unwrap().into_iter().filter(|e| e.kind == EdgeKind::Calls);
    let mut calls: Vec<_> = calls
        .map(|e| {
            let to = symbols.iter().find(|s| Some(s.id) == e.dst_symbol_id).unwrap();
            format!("{}:{} {}:{}", path(e.src_file_id), e.line.unwrap(), to.file_path, to.qualified_name)
        })
        .collect();
    calls.sort();
    let mut files: Vec<_> = files.iter().map(|f| f.path.clone()).collect();
    files.sort();
    (files, calls)
}

fn indexed(files: &[(&str, &str)]) -> (Vec<String>, Vec<String>) {
    let tmp = TempDir::new().unwrap();
    for (path, text) in files {
        write(tmp.path(), path, text);
    }
    index_repo(tmp.path(), 0, true).unwrap();
    graph(tmp.path())
}

#[test]
fn a_program_without_an_ending_is_indexed() {
    let (files, calls) = indexed(&[
        ("lib/tool.rb", "module Tool\n  def self.start\n  end\nend\n"),
        ("exe/tool", "#!/usr/bin/env ruby\nrequire 'tool'\nTool.start\n"),
        ("contrib/check", "#!/usr/bin/env python3\ndef scan():\n    pass\n\nscan()\n"),
        ("bin/cli", "#!/usr/bin/env node\nfunction run() {}\nmodule.exports = { run };\n"),
        ("test/cli.js", "const { run } = require('../bin/cli');\nrun();\n"),
        ("web/console", "#!/usr/bin/env php\n<?php\nfunction boot() {}\nboot();\n"),
        // None of these is one.
        ("configure", "#!/bin/sh\nrun() { :; }\nrun\n"),
        ("notes", "def scan():\n"),
        ("LICENSE", "#!/usr/bin/env python3\ndef scan(): pass\n"),
        ("run.txt", "#!/usr/bin/env python3\ndef scan(): pass\n"),
        ("empty", ""),
    ]);
    assert_eq!(files, ["bin/cli", "contrib/check", "exe/tool", "lib/tool.rb", "test/cli.js", "web/console"]);
    assert_eq!(
        calls,
        [
            "contrib/check:5 contrib/check:scan",
            "exe/tool:3 lib/tool.rb:Tool::start",
            "test/cli.js:2 bin/cli:run",
            "web/console:4 web/console:boot",
        ]
    );
}

/// `import build` is never the program `build`, also not in a folder with a dot.
#[test]
fn an_import_does_not_mean_the_program_of_that_name() {
    let (_, calls) = indexed(&[
        ("a.d/build", "#!/usr/bin/env python3\nimport build\nbuild.make()\n"),
        ("a.d/build.py", "def make():\n    pass\n"),
        ("a.d/use.py", "from build import make\nmake()\n"),
        ("gem/exe/row", "#!/usr/bin/env ruby\nrequire 'row'\nRow.new.fill\n"),
        ("gem/lib/row.rb", "class Row\n  def fill\n  end\nend\n"),
        ("js/pack", "#!/usr/bin/env node\nfunction pack() {}\nmodule.exports = { pack };\n"),
        ("js/pack.js", "exports.pack = function pack() {};\n"),
        ("js/use.js", "const { pack } = require('./pack');\npack();\n"),
        ("py/lint", "#!/usr/bin/env python3\ndef lint_all():\n    pass\n"),
        ("py/use.py", "from lint import lint_all\nlint_all()\n"),
    ]);
    assert_eq!(
        calls,
        [
            "a.d/build:3 a.d/build.py:make",
            "a.d/use.py:2 a.d/build.py:make",
            "gem/exe/row:3 gem/lib/row.rb:Row",
            "gem/exe/row:3 gem/lib/row.rb:Row::fill",
            "js/use.js:2 js/pack.js:pack",
        ]
    );
}

fn git(root: &Path, args: &[&str]) {
    let done = Command::new("git").arg("-C").arg(root).args(["-c", "user.email=t@example.com", "-c", "user.name=T"]).args(args).output().unwrap();
    assert!(done.status.success(), "{args:?}: {}", String::from_utf8_lossy(&done.stderr));
}

/// Each edit is followed like that of any file, also when it makes a program of a text or a text of a program.
fn follows_edits(path: &str, commit: bool) {
    const TOOL: &str = "#!/usr/bin/env ruby\nrequire_relative 'lib/tool'\nTool.start\n";
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    write(root, "lib/tool.rb", "module Tool\n  def self.start\n  end\n  def self.stop\n  end\nend\n");
    write(root, path, "Tool.start\n");
    git(root, &["init", "-q"]);
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "a"]);
    index_repo(root, 0, true).unwrap();
    assert_eq!(graph(root).0, ["lib/tool.rb"]);
    let start = format!("{path}:3 lib/tool.rb:Tool::start");
    let stop = format!("{path}:3 lib/tool.rb:Tool::stop");
    let steps: [(Option<&str>, Vec<String>); 7] = [
        (Some(TOOL), vec![start.clone()]),
        (Some(&TOOL.replace("Tool.start", "Tool.stop")), vec![stop]),
        (Some("Only a text now.\n"), vec![]),
        (Some(TOOL), vec![start.clone()]),
        (None, vec![]),
        (Some(TOOL), vec![start]),
        (Some("#!/bin/sh\nexit\n"), vec![]),
    ];
    for (at, (text, calls)) in steps.into_iter().enumerate() {
        std::thread::sleep(std::time::Duration::from_millis(15));
        match text {
            Some(text) => write(root, path, text),
            None => fs::remove_file(root.join(path)).unwrap(),
        }
        if commit {
            git(root, &["add", "-A"]);
            git(root, &["commit", "-qm", "b"]);
        }
        sync_files(root, &[]).unwrap();
        let (files, found) = graph(root);
        assert_eq!(found, calls, "{path}, commit {commit}, step {at}");
        assert_eq!(files.len(), 1 + calls.len(), "{path}, commit {commit}, step {at}");
        // Nothing is left to do.
        assert_eq!(sync_files(root, &[]).unwrap().files_parsed, 0);
    }
}

#[test]
fn sync_follows_a_program_in_the_root() {
    follows_edits("tool", false);
}

#[test]
fn sync_follows_a_program_below_the_root() {
    follows_edits("exe/tool", false);
}

#[test]
fn sync_follows_the_commits_of_a_program() {
    follows_edits("exe/tool", true);
}
