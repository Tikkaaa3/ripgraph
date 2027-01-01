//! The calls in the bodies of C macros. They have no link, because the lines that use a macro make its calls. Such a call
//! keeps the answer about a function open if some code uses the macro and the call can mean that function.

/// The start of the receiver of such a call, before the name of the macro. `#define CHECK(row) Row::check(row)` has
/// `@macro:CHECK::Row`, and `::check(row)` has `@macro:CHECK::`.
pub(crate) const CALL: &str = "@macro:";
/// The same for `row->check()`.
pub(crate) const MEMBER: &str = "@macro_member:";

/// What the receiver says of a call in the body of a macro.
pub(crate) struct InMacro<'r> {
    /// The macro.
    pub(crate) name: &'r str,
    pub(crate) is_member: bool,
    /// The class or namespace in front of the called name, empty for `::check(row)`.
    pub(crate) scope: Option<&'r str>,
}

impl InMacro<'_> {
    pub(crate) fn of(receiver: &str) -> Option<InMacro<'_>> {
        let member = receiver.strip_prefix(MEMBER);
        let rest = member.or_else(|| receiver.strip_prefix(CALL))?;
        let (name, scope) = rest.split_once("::").map_or((rest, None), |(name, scope)| (name, Some(scope)));
        Some(InMacro { name, is_member: member.is_some(), scope })
    }
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// The last word of a text, with what is before it.
pub(crate) fn last_word(text: &str) -> (&str, &str) {
    text.split_at(text.trim_end_matches(is_word).len())
}

/// Cuts the scope `a::B<C>::` off the end of a text. Gives the last name of it, which is empty for `::`. None: there is no
/// scope, or the text does not say its name (`CLASS_OF(x)::`, `a##b::`).
pub(crate) fn cut_scope(text: &str) -> (&str, Option<&str>) {
    let (mut before, mut scope) = (text, None);
    while let Some(mut front) = before.strip_suffix("::").map(str::trim_end) {
        let mut is_known = true;
        while let Some((open, close)) = [('<', '>'), ('(', ')')].into_iter().find(|(_, close)| front.ends_with(*close)) {
            let mut depth = 0;
            let opens = front.rfind(|c| {
                depth += i32::from(c == close) - i32::from(c == open);
                c == open && depth == 0
            });
            front = front[..opens.unwrap_or(0)].trim_end();
            is_known &= open == '<';
        }
        let (rest, name) = last_word(front);
        if before.len() == text.len() {
            scope = (is_known && !rest.ends_with('#')).then_some(name);
        }
        before = rest.trim_end();
        if name.is_empty() {
            break;
        }
    }
    (before, scope)
}

/// Whether a word in front of a name and its `(` is a type, so that the name is declared there.
pub(crate) fn is_type_word(word: &str) -> bool {
    let keywords = ["return", "else", "do", "throw", "new", "co_await", "co_return", "co_yield", "and", "or", "not"];
    !word.is_empty() && !keywords.contains(&word)
}

/// Whether a file has a macro of this name and no function: the macros of the file mean that one. A header can have both, for
/// two platforms. The code has no comments.
pub(crate) fn hides(code: &str, name: &str) -> bool {
    let mut is_macro = false;
    for (at, _) in code.match_indices(name) {
        let (before, behind) = (&code[..at], &code[at + name.len()..]);
        if before.ends_with(is_word) || behind.starts_with(is_word) {
            continue;
        }
        match last_word(before.trim_end_matches(|c: char| c.is_whitespace() || c == '*')).1 {
            "define" => is_macro = true,
            word if is_type_word(word) && behind.trim_start().starts_with('(') => return false,
            _ => {}
        }
    }
    is_macro
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scope_is_the_last_name_before_the_call() {
        let cases = [
            ("x = ::testing::internal::DeathTest::", ("x =", Some("DeathTest"))),
            ("return Suite<A, List<B>, NAMES_(C)>::", ("return", Some("Suite"))),
            ("if (::", ("if (", Some(""))),
            ("void CLASS_OF(a, b)<T>::", ("void", None)),
            ("a##b::", ("a##", None)),
            ("run", ("run", None)),
            ("x = ", ("x = ", None)),
        ];
        for (text, expected) in cases {
            assert_eq!(cut_scope(text), expected, "{text}");
        }
    }

    #[test]
    fn a_receiver_names_the_macro_and_the_scope() {
        let parts = |on: &'static str| InMacro::of(on).map(|call| (call.name, call.is_member, call.scope));
        assert_eq!(parts("@macro:CHECK"), Some(("CHECK", false, None)));
        assert_eq!(parts("@macro:CHECK::"), Some(("CHECK", false, Some(""))));
        assert_eq!(parts("@macro:CHECK::Row"), Some(("CHECK", false, Some("Row"))));
        assert_eq!(parts("@macro_member:CHECK"), Some(("CHECK", true, None)));
        assert_eq!(parts("row"), None);
    }

    #[test]
    fn a_macro_hides_the_functions_of_its_name() {
        assert!(hides("#define size(x) ((x).n)\n#define ROW(x) size(x)\nint n = size(x); return size(y);", "size"));
        for both in ["size_t size(int *p);\n#define size(x) 1\n", "#  define size(x) 1\nint *size (int);\n", "#define resize(x) size(x)\n", "#define size_of(x) 1\n"] {
            assert!(!hides(both, "size"), "{both}");
        }
    }
}
