//! One file, however broken, must never stop, hang or crash an index.

use ripgraph::model::SkipReason;
use ripgraph::parser::{parse_file_with_bytes_detailed, ParseOutcome};
use std::path::Path;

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
#[test]
fn a_file_the_parser_cannot_finish_is_skipped_with_a_reason() {
    let src = "  private val mStream: native_box = globalPool.alloc<native_box> {\n    opaque = null\n      openChannel2(\u{a0}\n        frameWidth = if (simple) -15 else 15, // Negative for the simple.\n        strategy = C_ORDINARY_PROFILE,\n      ) == C_OK,\n      globalPool.free(mStream)\n    }\n  }\n\n  @OptIn(RiskyInteger::class)\n  actual fun getItemsSeen(): Long {\n    check(!queueConsumer.closed) { \"closed\" }\n    return mStream.count_in.toLong()\n  }\n\n  actual fun end() {\n    queueConsumer.close()\n  }\n}\n";
    match parse("a.kt", src) {
        ParseOutcome::Skipped { reason, .. } => assert_eq!(reason, SkipReason::ParseLimit),
        ParseOutcome::Parsed(_) => panic!("expected this text to reach the parser limit"),
    }
    // The parser is usable again afterwards.
    assert!(matches!(parse("b.kt", "fun ok() {}\n"), ParseOutcome::Parsed(_)));
}
