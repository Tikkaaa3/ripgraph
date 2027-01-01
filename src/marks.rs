//! The attributes and annotations that give a function to other code: a macro that can hand it on, a framework, another
//! language. Nothing in the repository calls such a function by its name, so `dead` looks here before it says that nothing
//! uses it.

use crate::model::{Language, Symbol, SymbolKind};

/// The attributes of Rust that only say something about a function, and the macros that only wrap one. Any other is a macro
/// that gets the function (`#[pyfunction]`, `#[tauri::command]`) or exports it (`#[no_mangle]`).
const RUST_NOTES: [&str; 22] = [
    "allow", "async_recursion", "async_trait", "automatically_derived", "cfg", "cfg_attr", "clippy", "cold", "coverage", "deny",
    "deprecated", "diagnostic", "doc", "expect", "forbid", "inline", "instrument", "must_use", "rustfmt", "target_feature",
    "track_caller", "warn",
];

/// The annotations by which frameworks and other languages find what they call in Java and Kotlin, besides those that end in
/// `Handler`, `Listener` and `Mapping`. Most others are notes (`@Nullable`).
const JVM_CALLED: [&str; 47] = [
    "AfterExperiment", "Autowired", "Bean", "BeforeExperiment", "Benchmark", "Binds", "CName", "DELETE", "FXML", "FromJson", "GET",
    "HEAD", "InitBinder", "Inject", "JavascriptInterface", "JsConstructor", "JsExport", "JsMethod", "JsProperty", "JsonAnyGetter",
    "JsonAnySetter", "JsonCreator", "JsonGetter", "JsonProperty", "JsonSetter", "JsonValue", "ModelAttribute", "PATCH", "POST",
    "PUT", "PostConstruct", "PostLoad", "PostPersist", "PostRemove", "PostUpdate", "PreDestroy", "PrePersist", "PreRemove",
    "PreUpdate", "Preview", "Provides", "Scheduled", "Setup", "Subscribe", "TearDown", "ToJson", "TypeConverter",
];

/// Do functions of this language have such marks?
pub(crate) fn are_read_in(language: Language) -> bool {
    matches!(language, Language::Rust | Language::Java | Language::Kotlin)
}

/// The function has a mark that gives it to other code. `lines` are those of its file.
pub(crate) fn give_away(s: &Symbol, language: Language, lines: &[&str]) -> bool {
    let first = s.start_line.saturating_sub(1);
    if !matches!(s.kind, SymbolKind::Function | SymbolKind::Method) || first >= lines.len() {
        return false;
    }
    match language {
        // `#[uniffi::export]` can also be at the `impl` that the method is in.
        Language::Rust => {
            let block = || block_around(lines, first).filter(|_| s.kind == SymbolKind::Method);
            has_rust_macro(lines, first) || block().is_some_and(|at| has_rust_macro(lines, at))
        }
        Language::Java | Language::Kotlin => {
            let call = format!("{}(", s.name);
            let own = &lines[first..s.end_line.clamp(first, lines.len())];
            let Some(at) = own.iter().position(|line| line.contains(&call)) else { return false };
            let before_name = own[at].split(&call).next();
            own[..at].iter().copied().chain(before_name).any(|line| annotations(line).any(is_called_through))
        }
        _ => false,
    }
}

/// The line with the `{` of the block that the line `at` is in.
pub(crate) fn block_around(lines: &[&str], at: usize) -> Option<usize> {
    let mut closed = 0;
    for (i, line) in lines[..at.min(lines.len())].iter().enumerate().rev() {
        for c in line.split("//").next().unwrap_or(line).bytes().rev() {
            match c {
                b'}' => closed += 1,
                b'{' if closed == 0 => return Some(i),
                b'{' => closed -= 1,
                _ => {}
            }
        }
    }
    None
}

/// An attribute above the line that is no note. Between them are only comments and other lines of the declaration.
fn has_rust_macro(lines: &[&str], at: usize) -> bool {
    let above = lines[..at].iter().rev().map(|line| line.trim());
    let of_it = above.take_while(|line| line.starts_with("//") || !line.is_empty() && !line.ends_with([';', '{', '}']));
    of_it.filter(|line| !line.starts_with("//")).chain([lines[at]]).any(|line| {
        line.split("#[").skip(1).any(|attribute| {
            let path = attribute.trim_start_matches("unsafe(");
            let path = path.split(|c: char| !c.is_alphanumeric() && c != '_' && c != ':').next().unwrap_or("");
            let mut names = path.split("::");
            // `rustfmt::skip` and `tracing::instrument` are notes too.
            !path.is_empty() && !names.any(|name| RUST_NOTES.contains(&name))
        })
    })
}

/// `Bean` in `@Bean("main")`, `Foo` in `@org.acme.Foo`.
fn annotations(line: &str) -> impl Iterator<Item = &str> {
    line.split('@').skip(1).filter_map(|text| {
        let path = text.split(|c: char| !c.is_alphanumeric() && !"_.:".contains(c)).next()?;
        path.rsplit(['.', ':']).next()
    })
}

fn is_called_through(annotation: &str) -> bool {
    JVM_CALLED.contains(&annotation) || ["Handler", "Listener", "Mapping"].iter().any(|end| annotation.ends_with(end))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_attributes_of_a_function_are_right_above_it() {
        let has = |text: &str| {
            let lines: Vec<&str> = text.lines().collect();
            has_rust_macro(&lines, lines.len() - 1)
        };
        assert!(has("#[pyfunction]\nfn f() {"));
        assert!(has("#[uniffi::export(\n    async_runtime = \"tokio\",\n)]\n/// Opens it; then reads {\nfn f() {"));
        assert!(has("#[unsafe(no_mangle)] fn f() {"));
        assert!(!has("#[inline]\n#[must_use]\n#[tracing::instrument(skip(a))]\n#[rustfmt::skip]\nfn f() {"));
        assert!(!has("#[pyfunction]\nfn g() {}\nfn f() {"));
        assert!(!has("#[pyclass]\nstruct G;\n\nfn f() {"));
    }

    #[test]
    fn the_block_around_a_line() {
        let lines: Vec<&str> = "impl A {\n  fn f() { g(); }\n  fn h() {\n  }\n  fn i() {}\n}\nfn j() {}".lines().collect();
        assert_eq!((block_around(&lines, 4), block_around(&lines, 3), block_around(&lines, 6)), (Some(0), Some(2), None));
    }
}
