use ripgraph::model::{EdgeKind, Language, SymbolKind};
use ripgraph::store::GraphStore;
use std::fs;
use tempfile::TempDir;

fn write_file(dir: &TempDir, rel: &str, content: &str) {
    let p = dir.path().join(rel);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(p, content).unwrap();
}

#[test]
fn q2_h_detection_cpp_vs_c_and_macro_blanking_with_real_fn_guard() {
    let tmp = TempDir::new().unwrap();
    // C++ header with .h extension + fmt-style no-op macros
    write_file(
        &tmp,
        "include/fmt/core.h",
        r#"#pragma once
#define FMT_CONSTEXPR constexpr
#define FMT_INLINE inline
#define FMT_EXPORT
#define FMT_API FMT_EXPORT
#define FMT_BEGIN_NAMESPACE namespace fmt {
#define FMT_END_NAMESPACE }

FMT_BEGIN_NAMESPACE

template <typename T>
class basic_buffer {
public:
    FMT_CONSTEXPR void push_back(T v) {}
};

FMT_API FMT_INLINE void vformat_core(int x) {}

FMT_END_NAMESPACE
"#,
    );
    // Pure C header with .h extension, function-like attribute macro, and comment mentioning C++ words
    write_file(
        &tmp,
        "src/panel.h",
        r#"#ifndef PANEL_H
#define PANEL_H
/* Note: unlike C++ nullptr / constexpr / template, C uses NULL */
#define ATTR_NONNULL(...)
#define ATTR_UNUSED

struct Panel {
    int count;
};

void CRT_setMouse(int enabled);
ATTR_NONNULL(1) void Panel_draw(struct Panel* p, int flags);
#endif
"#,
    );
    write_file(
        &tmp,
        "src/panel.c",
        r#"#include "panel.h"

void CRT_setMouse(int enabled) {
    (void)enabled;
}

ATTR_NONNULL(1) void Panel_draw(struct Panel* p, int flags) {
    CRT_setMouse(flags);
}
"#,
    );

    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let store = GraphStore::open(tmp.path()).unwrap();
    let files = store.all_files().unwrap();
    let syms = store.all_symbols().unwrap();
    let edges = store.all_edges().unwrap();

    let core_h = files.iter().find(|f| f.path == "include/fmt/core.h").unwrap();
    assert_eq!(
        core_h.language,
        Language::Cpp,
        "C++ .h header with namespace/template/class must be detected as Language::Cpp"
    );
    let panel_h = files.iter().find(|f| f.path == "src/panel.h").unwrap();
    assert_eq!(
        panel_h.language,
        Language::C,
        "C .h header (even with C++ keywords in comments) must stay Language::C"
    );

    // No-op macros blanked cleanly so `vformat_core` and `Panel_draw` are parsed cleanly.
    let vformat_core = syms
        .iter()
        .find(|s| s.name == "vformat_core")
        .expect("FMT_API FMT_INLINE void vformat_core must be indexed");
    assert_eq!(vformat_core.kind, SymbolKind::Function);
    assert_eq!(vformat_core.start_line, 17, "macro blanking must preserve line numbers");

    let panel_draw = syms
        .iter()
        .find(|s| s.name == "Panel_draw")
        .expect("ATTR_NONNULL(1) void Panel_draw must be indexed");
    let crt_mouse = syms
        .iter()
        .find(|s| s.name == "CRT_setMouse")
        .expect("real C function CRT_setMouse must be indexed");
    assert!(
        edges.iter().any(|e| {
            e.kind == EdgeKind::Calls
                && e.src_symbol_id == Some(panel_draw.id)
                && e.dst_symbol_id == Some(crt_mouse.id)
        }),
        "real function CRT_setMouse must NOT be blanked; call edge Panel_draw -> CRT_setMouse expected"
    );
}

#[test]
fn q2_cpp_operators_templates_namespaces_new_includes_receivers_and_inheritance() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "include/fmt/core.h",
        r#"#pragma once
namespace fmt {
namespace detail {

class BaseBuffer {
public:
    void reserve(int n) {}
};

template <typename T>
class MemoryBuffer : public BaseBuffer {
public:
    MemoryBuffer() {}
    MemoryBuffer(int cap) {}

    template <typename U>
    void append(U item) {
        this->reserve(16);
    }

    bool operator==(const MemoryBuffer& other) const {
        return true;
    }

    void flush();
};

template <typename T>
void format_to(T& out) {}

} // namespace detail

void vformat(int code) {}
} // namespace fmt
"#,
    );
    write_file(
        &tmp,
        "include/fmt/format.h",
        r#"#pragma once
#include "core.h"

namespace fmt {
namespace detail {

void MemoryBuffer::flush() {
    this->reserve(32);
}

} // namespace detail
} // namespace fmt
"#,
    );
    write_file(
        &tmp,
        "src/app.cc",
        r#"#include "fmt/format.h"

class Runner {
    fmt::detail::MemoryBuffer* m_buf;
public:
    void run(const fmt::detail::MemoryBuffer& param) {
        fmt::vformat(1);
        fmt::detail::MemoryBuffer local;
        local.append<int>(42);
        param.append(7);
        this->m_buf->append(9);
        auto* heap = new fmt::detail::MemoryBuffer(64);
        heap->flush();
        fmt::detail::format_to<int>(local);
    }
};
"#,
    );

    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let store = GraphStore::open(tmp.path()).unwrap();
    let files = store.all_files().unwrap();
    let syms = store.all_symbols().unwrap();
    let edges = store.all_edges().unwrap();

    // No symbol should be named a C++ keyword.
    for s in &syms {
        assert!(
            !matches!(
                s.name.as_str(),
                "template" | "const" | "constexpr" | "namespace" | "class" | "struct"
            ),
            "unexpected C++ keyword symbol: {:?}",
            s
        );
    }

    // Namespace free function is Function, not Method.
    let vformat = syms.iter().find(|s| s.name == "vformat").unwrap();
    assert_eq!(vformat.kind, SymbolKind::Function);
    assert_eq!(vformat.qualified_name, "fmt::vformat");

    // Out-of-line method prepends namespace.
    let flush = syms
        .iter()
        .find(|s| s.name == "flush" && s.qualified_name == "fmt::detail::MemoryBuffer::flush")
        .expect("out-of-line method MemoryBuffer::flush must prepend namespace fmt::detail");
    assert_eq!(flush.kind, SymbolKind::Method);

    // Operator and template function names are clean.
    assert!(
        syms.iter().any(|s| s.name == "operator=="),
        "operator== must be indexed cleanly"
    );
    let format_to = syms
        .iter()
        .find(|s| s.name == "format_to")
        .expect("template function format_to must have clean name without <T>");
    assert_eq!(format_to.kind, SymbolKind::Function);

    // Inheritance edge: MemoryBuffer -> BaseBuffer.
    let base_cls = syms.iter().find(|s| s.name == "BaseBuffer").unwrap();
    let mem_cls = syms
        .iter()
        .find(|s| s.name == "MemoryBuffer" && s.kind == SymbolKind::Class)
        .unwrap();
    assert!(
        edges.iter().any(|e| {
            e.kind == EdgeKind::Inherits
                && e.src_symbol_id == Some(mem_cls.id)
                && e.dst_symbol_id == Some(base_cls.id)
        }),
        "MemoryBuffer must have Inherits edge to BaseBuffer"
    );

    // `this->reserve(16)` in `MemoryBuffer::append` resolves to `BaseBuffer::reserve`.
    let reserve = syms.iter().find(|s| s.name == "reserve").unwrap();
    let append = syms.iter().find(|s| s.name == "append").unwrap();
    assert!(
        edges.iter().any(|e| {
            e.kind == EdgeKind::Calls
                && e.src_symbol_id == Some(append.id)
                && e.dst_symbol_id == Some(reserve.id)
        }),
        "this->reserve() inside MemoryBuffer::append must resolve to BaseBuffer::reserve"
    );

    // `#include` edge from app.cc -> format.h and format.h -> core.h.
    let app_f = files.iter().find(|f| f.path == "src/app.cc").unwrap();
    let format_h = files.iter().find(|f| f.path == "include/fmt/format.h").unwrap();
    let core_h = files.iter().find(|f| f.path == "include/fmt/core.h").unwrap();
    assert!(
        edges.iter().any(|e| e.kind == EdgeKind::Imports && e.src_file_id == app_f.id && e.dst_file_id == format_h.id),
        "app.cc must have Imports edge to include/fmt/format.h"
    );
    assert!(
        edges.iter().any(|e| e.kind == EdgeKind::Imports && e.src_file_id == format_h.id && e.dst_file_id == core_h.id),
        "format.h must have Imports edge to include/fmt/core.h"
    );

    // Calls inside Runner::run:
    let run = syms.iter().find(|s| s.name == "run").unwrap();
    let calls_from_run: Vec<_> = edges
        .iter()
        .filter(|e| e.kind == EdgeKind::Calls && e.src_symbol_id == Some(run.id))
        .collect();

    // 1. Transitive include: fmt::vformat(1) -> core.h::vformat
    assert!(
        calls_from_run.iter().any(|e| e.dst_symbol_id == Some(vformat.id)),
        "fmt::vformat(1) must resolve through transitive #include closure to core.h::vformat"
    );
    // 2. Template call: fmt::detail::format_to<int>(local) -> format_to
    assert!(
        calls_from_run.iter().any(|e| e.dst_symbol_id == Some(format_to.id)),
        "fmt::detail::format_to<int>(local) must resolve to format_to"
    );
    // 3. Receiver typing (local, param, field): calls to MemoryBuffer::append at lines 9, 10, 11
    let append_lines: Vec<usize> = calls_from_run
        .iter()
        .filter(|e| e.dst_symbol_id == Some(append.id))
        .filter_map(|e| e.line)
        .collect();
    assert!(
        append_lines.contains(&9) && append_lines.contains(&10) && append_lines.contains(&11),
        "expected local/param/field receiver calls to append at lines 9, 10, 11; got {append_lines:?}"
    );
    // 4. `new MemoryBuffer(64)` -> 1-arg constructor (not 0-arg constructor) + class
    let ctor_0 = syms
        .iter()
        .find(|s| s.name == "MemoryBuffer" && s.kind == SymbolKind::Method && s.signature.contains("()"))
        .unwrap();
    let ctor_1 = syms
        .iter()
        .find(|s| s.name == "MemoryBuffer" && s.kind == SymbolKind::Method && s.signature.contains("int cap"))
        .unwrap();
    assert!(
        calls_from_run.iter().any(|e| e.dst_symbol_id == Some(ctor_1.id)),
        "new MemoryBuffer(64) must resolve to 1-arg constructor"
    );
    assert!(
        !calls_from_run.iter().any(|e| e.dst_symbol_id == Some(ctor_0.id)),
        "new MemoryBuffer(64) must NOT resolve to 0-arg constructor"
    );
    // 5. `auto* heap = new MemoryBuffer(64); heap->flush();` -> out-of-line flush
    assert!(
        calls_from_run.iter().any(|e| e.dst_symbol_id == Some(flush.id)),
        "auto* heap = new MemoryBuffer(64); heap->flush() must resolve to out-of-line flush"
    );
}

#[test]
fn a_macro_for_try_or_catch_does_not_end_the_class() {
    let source = |defines: &str| {
        format!(
            "{defines}\nclass Buffer {{\n public:\n  ~Buffer() {{\n    LIB_TRY {{ flush(); }}\n    LIB_CATCH(...) {{}}\n  }}\n  void flush() {{}}\n  int size() {{ return 1; }}\n  int count() {{ return this->size(); }}\n}};\n"
        )
    };
    let index = |text: &str| {
        let tmp = TempDir::new().unwrap();
        write_file(&tmp, "a.cpp", text);
        ripgraph::index_repo(tmp.path(), 0, true).unwrap();
        // The last name is dropped first: the index has to be closed before the folder goes, or Windows keeps the folder.
        let store = GraphStore::open(tmp.path()).unwrap();
        (tmp, store)
    };
    let (_tmp, store) = index(&source(
        "#ifdef LIB_EXCEPTIONS\n#  define LIB_TRY try\n#  define LIB_CATCH(x) catch (x)\n#else\n#  define LIB_TRY if (true)\n#  define LIB_CATCH(x) if (false)\n#endif",
    ));
    let symbols = store.all_symbols().unwrap();
    let names: Vec<&str> = symbols.iter().map(|s| s.qualified_name.as_str()).collect();
    for name in ["Buffer::flush", "Buffer::size", "Buffer::count"] {
        assert!(names.contains(&name), "{name}: {names:?}");
    }
    let size = symbols.iter().find(|s| s.name == "size").unwrap().id;
    assert!(store.all_edges().unwrap().iter().any(|e| e.dst_symbol_id == Some(size)), "this->size()");
    // A macro that only starts like `catch` is a call like any other.
    let (_tmp, store) = index("#define LIB_CATCH(x) catcher(x)\nvoid catcher(int x) {}\nvoid go() {\n  LIB_CATCH(1);\n}\n");
    assert!(store.raw_calls().unwrap().iter().any(|c| c.callee == "LIB_CATCH"));
}
