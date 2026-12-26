//! One file, however broken, must never stop, hang or crash an index.

use ripgraph::model::SkipReason;
use ripgraph::parser::{parse_file_with_bytes_detailed, ParseOutcome};
use std::path::Path;
use std::process::Command;

fn parse(name: &str, text: &str) -> ParseOutcome {
    parse_file_with_bytes_detailed(Path::new("."), Path::new(name), name, text.as_bytes().to_vec(), 1, 1)
}

const SAMPLES: &[(&str, &str)] = &[
    ("a.rs", "/// doc\npub fn leaf(a: i32) -> i32 { a }\nimpl S { fn call(&self) { self.leaf(1); leaf(2) } }\nm!(x, |a: B| { a.c() });\n"),
    ("a.ts", "export class A { private x: B; run(a: string): B { return this.x.go(`t${a}`); } }\nexport const f = (n: number) => g(n);\n"),
    ("a.tsx", "export function V(p: P) { return <Leaf a={p.b} onClick={() => go(1)} />; }\n"),
    ("a.js", "const { a, b } = require('./b');\nclass A extends B { m(x) { return a(x).b['c'](1); } }\nmodule.exports = A;\n"),
    ("a.py", "@deco(1)\ndef leaf(a: int = 1) -> int:\n    \"\"\"doc\"\"\"\n    return self.x.go(f\"{a}\")\n\nclass A(B):\n    x: C = C()\n"),
    ("a.go", "package a\n\nimport \"b/c\"\n\n// Leaf does.\nfunc (s *S) Leaf(a int) (int, error) { return c.Go(s.x[a]), nil }\n"),
    ("A.cs", "namespace N { [Attr(1)] public class A : B { public C D { get; set; } public int M(string s = \"x\") => D.Go<int>(s, x => x.Y()); } }\n"),
    ("A.java", "package a;\nimport b.C;\npublic class A<T extends C> extends B { @Ann(\"x\") int m(String[] a, final C c) { return c.go(a[0], new D(1) { }); } }\n"),
    ("a.c", "/* Ctrl + (x) */\n#define API(x) x /* \"s\" */\n#define S \"text\"\nstatic int leaf(int a) { return a; }\nint Main_fn(void) { return leaf(1); }\n"),
    ("a.cpp", "#include \"b.h\"\n// go (x)\ntemplate <typename T> class A : public B { public: int m(T a) const { return b_->go(a); } };\nint N::A::x(int y) { return m(y); }\n"),
    ("a.h", "#ifndef H\n#define H\nEXPORT int Leaf_fn(const char *s);\n#endif\n"),
    ("a.rb", "module M\n  class A < B\n    attr_reader :x\n    def leaf(a, b: 1)\n      x.go(a) { |y| y.z \"#{a}\" }\n    end\n    alias other leaf\n  end\nend\n"),
    ("a.php", "<?php\nnamespace N;\nuse B\\C;\nclass A extends C { public function __construct(private D $d) {} public function m(string $s): ?D { return $this->d->go(\"x{$s}\"); } }\n"),
    ("a.kt", "package a\nimport b.C\nclass A(val c: C) : B() {\n  @Ann(1)\n  fun m(x: Int): Int = c.go(x) { it.y(\"$x\") }\n  var p = 1\n    get() = field\n}\n"),
    ("a.swift", "import B\npublic final class A: C { let d: D\n  init(_ d: D) { self.d = d }\n  func m(at x: Int) -> D? { d.go(x) { $0.y(\"\\(x)\") } }\n}\n"),
    ("a.ps1", "function Get-Leaf { param([int]$A) return $A }\nGet-Leaf -A 1\n"),
    ("a.sh", "#!/bin/sh\nleaf() { echo \"$1\"; }\nleaf \"a b\"\n"),
    ("a.sql", "CREATE TABLE t (id INT, b TEXT);\nCREATE VIEW v AS SELECT * FROM t;\n"),
    ("a.md", "# Title\n\ntext `code` [link](a.rs)\n\n```rs\nfn a() {}\n```\n## Sub (x)\n"),
];

fn failure(name: &str, text: &str) -> Option<String> {
    match parse(name, text) {
        ParseOutcome::Parsed(_) => None,
        ParseOutcome::Skipped { reason, detail, .. } => {
            Some(format!("{name}: {} {detail:?}\n{text:?}", reason.as_str()))
        }
    }
}

#[test]
fn non_ascii_text_anywhere_never_breaks_a_file() {
    let bad: Vec<String> = std::thread::scope(|s| {
        let jobs: Vec<_> = SAMPLES
            .iter()
            .map(|&(name, text)| {
                s.spawn(move || {
                    let mut out = Vec::new();
                    out.extend(failure(name, text));
                    for (at, _) in text.char_indices() {
                        // 2, 3 and 4 byte characters, and a space the scanners may not know.
                        for ch in ['é', '←', '😀', '\u{a0}'] {
                            out.extend(failure(name, &format!("{}{ch}{}", &text[..at], &text[at..])));
                        }
                    }
                    out
                })
            })
            .collect();
        jobs.into_iter().flat_map(|j| j.join().unwrap()).collect()
    });
    assert!(bad.is_empty(), "{} failures, first: {}", bad.len(), bad[0]);
}

#[test]
fn cut_off_files_never_break() {
    for &(name, text) in SAMPLES {
        for (at, _) in text.char_indices() {
            if let Some(e) = failure(name, &text[..at]) {
                panic!("{e}");
            }
        }
    }
}

#[test]
fn syntax_that_the_grammar_cannot_read_costs_no_symbol() {
    let read = |name: &str, text: &str| match parse(name, text) {
        ParseOutcome::Parsed(pf) => {
            let names: Vec<String> = pf.symbols.iter().map(|s| s.qualified_name.to_string()).collect();
            let calls: Vec<String> = pf.calls.iter().map(|c| format!("{}:{}", c.callee_name, c.line)).collect();
            (names.join(" "), calls.join(" "), pf.has_parse_error)
        }
        ParseOutcome::Skipped { .. } => panic!("skipped: {text}"),
    };
    let ok = |names: &str, calls: &str| (names.to_string(), calls.to_string(), false);
    assert_eq!(
        read("a.kt", "class K {\n  fun t() {\n    val b = suspend {\n      g()\n    }\n  }\n  fun n() {}\n}\n"),
        ok("K K::t K::n", "g:4")
    );
    assert_eq!(
        read("b.kt", "context(project: Project, log: (Int) -> Unit)\ninternal fun show(x: Int) {\n  go(x)\n}\n\nclass K {\n  context(Scope) fun m() {}\n}"),
        ok("show K K::m", "go:3")
    );
    assert_eq!(
        read("d.kt", "fun show(x: Any, f: context(Scope) () -> Unit) {\n  when (x) {\n    is Text if ok(x) -> one()\n    else if big(x) -> two()\n    else -> three()\n  }\n  if (x is Text) four()\n}\n"),
        ok("show", "ok:3 one:3 big:4 two:4 three:5 four:7")
    );
    assert_eq!(
        read("e.kt", "class K\nactual constructor(val a: Int) : Base() {\n  fun m() { go() }\n}\n"),
        ok("K K::m", "Base:2 go:3")
    );
    // Calls and types that only look like it.
    assert_eq!(
        read("c.kt", "class K {\n  suspend fun load(f: suspend () -> Unit) {\n    context(scope)\n    val a = 1\n    f()\n  }\n}\n"),
        ok("K K::load", "context:3 f:5")
    );
    let swift = "struct Text {\n  let a = \"\"\"\n    one \\\n    two\n    \"\"\"\n  func n() { go() }\n}\nstruct Next {}\n";
    let unix = read("a.swift", swift);
    assert_eq!(unix, ok("Text Text::a Text::n Next", "go:6"));
    assert_eq!(read("a.swift", &swift.replace('\n', "\r\n")), unix);
    assert_eq!(
        read("b.swift", "func run(done: @escaping (Out) -> Void) throws {\n  nonisolated(unsafe) var n = 0\n  for m in try all() { use(m) }\n  done(.success(()))\n}\n"),
        ok("run", "all:3 use:3 done:4 success:4")
    );
}

#[test]
fn a_syntax_error_costs_only_its_statement() {
    let read = |name: &str, text: &str| match parse(name, text) {
        ParseOutcome::Parsed(pf) => {
            let names: Vec<String> = pf.symbols.iter().map(|s| s.qualified_name.to_string()).collect();
            let calls: Vec<String> =
                pf.calls.iter().map(|c| format!("{}>{}", c.caller_qualified_name, c.callee_name)).collect();
            assert!(pf.has_parse_error, "{text}");
            (names.join(" "), calls.join(" "))
        }
        ParseOutcome::Skipped { .. } => panic!("skipped: {text}"),
    };
    let ok = |names: &str, calls: &str| (names.to_string(), calls.to_string());
    // An error in a statement of a block, with brackets in texts and comments around it.
    let kotlin = "/** A { */\nclass A(val f: () -> Int = { 1 }) : Base() {\n    enum class Color { RED; fun hue() = one() }\n\n    fun load(x: Any) = run {\n        two(\"}\")\n        val r = a ? b : c\n        three()\n    }\n\n    fun after() { four() }\n    companion object {\n        fun make() { five() }\n    }\n}\n\nfun top() { six() }\n";
    assert_eq!(
        read("a.kt", kotlin),
        ok(
            "A A::Color A::Color::RED A::Color::hue A::load A::after A::make top",
            "A>Base A::Color::hue>one A::load>run A::load>two A::load>three A::after>four A::make>five top>six"
        )
    );
    // The head of a class: it keeps its name and members, and what follows is not one.
    assert_eq!(
        read("b.kt", "class B\n? constructor(val a: Int) : Base() {\n    fun b() { one() }\n}\n\nfun top() { two() }\n"),
        ok("B B::b top", "B::b>one top>two")
    );
    let swift = "public final class Op: Base {\n    #if os(Linux)\n    let a = 1\n    #endif\n    init(x: Int) { one() }\n    func broken() {\n        two(\"\\(x + \"}\")\")\n        let r = = b\n        three()\n    }\n    enum Kind { case a; func k() { four() } }\n    class func make() -> Op { five() }\n}\n\nfunc free() { six() }\n";
    let (names, calls) = read("a.swift", swift);
    assert_eq!(names, "Op Op::a Op::init Op::broken Op::Kind Op::Kind::a Op::Kind::k Op::make free");
    assert_eq!(calls, "Op::init>one Op::broken>two Op::broken>three Op::Kind::k>four Op::make>five free>six");
}

#[test]
fn a_qt_translation_is_text_and_not_typescript() {
    let body = "<context>\n<name>Dialog</name>\n<message>\n<source>Open Wallet</source>\n<translation>go(1)</translation>\n</message>\n</context>\n</TS>\n";
    let parsed = |text: &str| match parse("a_de.ts", text) {
        ParseOutcome::Parsed(pf) => pf,
        ParseOutcome::Skipped { .. } => panic!("skipped: {text}"),
    };
    for head in [
        "<TS version=\"2.1\" language=\"de\">\n",
        "\u{feff}<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<!DOCTYPE TS>\n<TS version=\"2.1\" sourcelanguage=\"en\">\n",
        "<!DOCTYPE TS []>\r\n<TS\r\nversion=\"1.1\">\r\n",
    ] {
        let pf = parsed(&format!("{head}{body}"));
        assert!(!pf.has_parse_error && pf.calls.is_empty() && pf.symbols.is_empty(), "{head}");
        assert!(pf.file_fts_text.contains("Open Wallet"), "{head}");
    }
    // TypeScript that only holds such a text, and an old type assertion.
    let pf = parsed(&format!("export function load() {{ return parse(`<TS version=\"2.1\">{body}`); }}\n"));
    assert_eq!((pf.symbols.len(), pf.calls.len()), (1, 1));
    let pf = parsed("<TS>load();\nfunction load() {}\n// </TS>");
    assert_eq!((pf.symbols.len(), pf.calls.len()), (1, 1));
}

#[test]
fn kotlin_annotation_at_the_end_of_the_file_ends() {
    for text in [
        "class A\n@Foo",
        "class A {\n  val x = 1\n  @Foo",
        "class A {\n  var x = 1\n  @Foo(",
        "val x: Int\n@Foo",
        "val x: Int\n@Foo(\"a\")",
    ] {
        assert!(matches!(parse("a.kt", text), ParseOutcome::Parsed(_)), "{text:?}");
    }
}

#[test]
fn c_text_after_a_multi_byte_separator_is_still_read() {
    let src = "/* Word left: Ctrl + ← (modifier 5) */\nint a←Demo_fn(int x) {\n  return x;\n}\nint Other_fn(void) { return Demo_fn(1); }\n";
    let ParseOutcome::Parsed(pf) = parse("a.c", src) else { panic!("skipped") };
    assert!(pf.symbols.iter().any(|s| s.name == "Other_fn"));
}

/// Error recovery on this text takes millions of parser steps (seconds; minutes in a longer file).
/// Only on Windows: the Kotlin scanner asks the C library whether `\u{a0}` is a space, and Linux
/// says no. The limit itself has a test on every system in `parser.rs`.
#[cfg(windows)]
const ENDLESS_KT: &str = "  private val mStream: native_box = globalPool.alloc<native_box> {\n    opaque = null\n      openChannel2(\u{a0}\n        frameWidth = if (simple) -15 else 15, // Negative for the simple.\n        strategy = C_ORDINARY_PROFILE,\n      ) == C_OK,\n      globalPool.free(mStream)\n    }\n  }\n\n  @OptIn(RiskyInteger::class)\n  actual fun getItemsSeen(): Long {\n    check(!queueConsumer.closed) { \"closed\" }\n    return mStream.count_in.toLong()\n  }\n\n  actual fun end() {\n    queueConsumer.close()\n  }\n}\n";

#[cfg(windows)]
#[test]
fn a_file_the_parser_cannot_finish_is_skipped_with_a_reason() {
    match parse("a.kt", ENDLESS_KT) {
        ParseOutcome::Skipped { reason, .. } => assert_eq!(reason, SkipReason::ParseLimit),
        ParseOutcome::Parsed(_) => panic!("expected this text to reach the parser limit"),
    }
    // The parser is usable again afterwards.
    assert!(matches!(parse("b.kt", "fun ok() {}\n"), ParseOutcome::Parsed(_)));
}

fn run(root: &Path, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_ripgraph"))
        .args(args)
        .env("RIPGRAPH_STORAGE", "local")
        .current_dir(root)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

/// `coverage` and `coverage_note` of `impact <spec>`.
fn coverage(root: &Path, spec: &str) -> (String, String) {
    let out = run(root, &["impact", spec, "--format", "json", "--classifier", "none"]);
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    let r = if v["report"].is_object() { &v["report"] } else { &v };
    let text = |k: &str| r[k].as_str().unwrap_or("").to_string();
    (text("coverage"), text("coverage_note"))
}

fn git(root: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(root)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}

fn rows(root: &Path, sql: &str) -> i64 {
    let c = rusqlite::Connection::open(root.join(".ripgraph/index.db")).unwrap();
    c.query_row(sql, [], |r| r.get(0)).unwrap()
}

/// `caller()` calls `target()`; `pad` bytes of comments make the file too large to parse.
fn caller(name: &str, pad: usize) -> String {
    let mut s = format!("import {{ {name} }} from './target';\nexport function caller() {{ return {name}(); }}\n");
    while s.len() < pad {
        s.push_str("// padding padding padding padding padding\n");
    }
    s
}

#[test]
fn a_call_in_a_skipped_file_makes_the_answer_partial() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    let write = |name: &str, text: &str| std::fs::write(root.join(name), text).unwrap();
    git(root, &["init", "-q"]);
    write(".gitignore", ".ripgraph\n");
    write("target.ts", "export function target() { return 1; }\nexport function other() { return 2; }\nfunction hidden() { return 3; }\n");
    write("big.ts", &(caller("target", 1_600_000) + "hidden();\n"));
    // Another language can't call the target.
    write("main.py", "def user():\n    return other()\n");
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "a"]);
    run(root, &["index"]);

    let (cov, note) = coverage(root, "target.ts:target");
    assert_eq!(cov, "partial");
    assert!(note.contains("big.ts"), "{note}");
    assert_eq!(coverage(root, "target.ts:other").0, "exact");
    // Not exported: the skipped file can't call it.
    assert_eq!(coverage(root, "target.ts:hidden").0, "exact");

    // The next query sees the edit: now small enough to read, and it calls `other`.
    write("big.ts", &caller("other", 0));
    assert_eq!(coverage(root, "target.ts:target").0, "exact");
    let out = run(root, &["impact", "target.ts:other"]);
    assert!(out.contains("caller"), "{out}");
    assert_eq!(rows(root, "SELECT count(*) FROM skipped_files"), 0);
    assert_eq!(rows(root, "SELECT count(*) FROM skipped_names"), 0);
}

#[test]
fn a_file_that_becomes_unreadable_leaves_no_stale_links() {
    let call = "fun caller(): Int = computeTotal()\n";
    let too_large = format!("package a\n{}{call}", "// padding padding padding padding padding\n".repeat(40_000));
    let unreadable = [
        too_large,
        #[cfg(windows)]
        format!("{ENDLESS_KT}{call}"),
    ];
    for (args, text) in [vec!["sync", "caller.kt"], vec!["index"]].iter().flat_map(|a| unreadable.iter().map(move |t| (a, t))) {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let write = |name: &str, text: &str| std::fs::write(root.join(name), text).unwrap();
        write("Target.kt", "package a\nfun computeTotal(): Int = 1\n");
        write("caller.kt", "package a\nfun caller(): Int = computeTotal()\n");
        run(root, &["index"]);
        assert_eq!(rows(root, "SELECT count(*) FROM files"), 2);
        assert_eq!(rows(root, "SELECT count(*) FROM edges WHERE kind = 0"), 1);

        write("caller.kt", text);
        run(root, args);
        assert_eq!(rows(root, "SELECT count(*) FROM files"), 1, "{args:?}");
        assert_eq!(rows(root, "SELECT count(*) FROM edges WHERE kind = 0"), 0, "{args:?}");
        let (cov, note) = coverage(root, "Target.kt:computeTotal");
        assert_eq!(cov, "partial", "{args:?}");
        assert!(note.contains("caller.kt"), "{note}");
    }
}
