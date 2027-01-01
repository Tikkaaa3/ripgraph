//! Go types as a file writes them, reduced to what the calls on their values need.

/// In front of the steps to the type of a value: `Config.Groups.[].Get()`. The start can also be a function, `load()`, or
/// a name of which nothing is known, `?groups`.
pub(crate) const GO_VALUE: &str = "@go:";

/// Behind the name of a type with type arguments: `atomic/Pointer<>`.
pub(crate) const TYPE_ARGS: &str = "<>";

/// The type that `raw` names: `caddyhttp/Handler` for `*caddyhttp.Handler`. In front stands `[]` for each list, array or
/// map around it and `<-` for each channel. A function is what it gives: `(Server,Client)`. Empty for a type without a name.
pub(crate) fn written_type(raw: &str) -> String {
    let mut around = String::new();
    let mut ty = raw.trim();
    loop {
        let is_word = |word: &str| ty.strip_prefix(word).is_some_and(|rest| !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_'));
        let (mark, inner) = if let Some(inner) = ty.strip_prefix('*') {
            ("", Some(inner))
        } else if ty.starts_with('(') {
            ("", ty[1..].strip_suffix(')'))
        } else if ty.starts_with('[') {
            ("[]", after_brackets(ty))
        } else if is_word("map") {
            ("[]", after_brackets(ty[3..].trim_start()))
        } else if let Some(inner) = ty.strip_prefix("<-chan") {
            ("<-", Some(inner))
        } else if is_word("chan") {
            ("<-", Some(ty[4..].trim_start_matches(['<', '-'])))
        } else if is_word("struct") {
            return around + &anonymous_struct(ty);
        } else if is_word("func") {
            return format!("{around}({})", results_behind(&ty[4..]).unwrap_or_default());
        } else {
            break;
        };
        let Some(inner) = inner else { return String::new() };
        around.push_str(mark);
        ty = inner.trim();
    }
    let (name, args) = ty.split_once('[').map_or((ty, ""), |(name, _)| (name.trim(), TYPE_ARGS));
    let (package, name) = name.split_once('.').map_or((None, name), |(package, name)| (Some(package.trim()), name.trim()));
    let is_name = |name: &str| !name.is_empty() && !name.starts_with(|c: char| c.is_ascii_digit()) && name.chars().all(|c| c.is_alphanumeric() || c == '_');
    match package {
        Some(package) if is_name(package) && is_name(name) => format!("{around}{package}/{name}{args}"),
        None if is_name(name) && !is_builtin(name) && !is_word_of_type(name) => format!("{around}{name}{args}"),
        _ => String::new(),
    }
}

/// The name that a `struct { .. }` without one gets from its text.
pub(crate) fn anonymous_struct(text: &str) -> String {
    let hash = crate::parser::name_hash(text);
    format!("struct_{:08x}", (hash ^ (hash >> 32)) as u32)
}

/// The types of what the function with this signature gives (`written_type`), with a comma between them: `Server,Client`.
/// The last ones without a name are left out.
pub(crate) fn result_types(sig: &str) -> Option<String> {
    let mut rest = sig.trim().strip_prefix("func ")?.trim_start();
    if rest.starts_with('(') {
        rest = after_brackets(rest)?;
    }
    // `Map[K comparable, V any](m map[K]V) []V`
    rest = &rest[rest.find(['(', '['])?..];
    if rest.starts_with('[') {
        rest = after_brackets(rest)?.trim_start();
    }
    results_behind(rest).filter(|types| !types.is_empty())
}

/// Result number `at` of `Server,Client`.
pub(crate) fn nth(types: &str, at: usize) -> &str {
    split_list(types).get(at).copied().unwrap_or("")
}

/// The types behind the parameters at the start of `(port int) (*Server, error)`.
fn results_behind(params: &str) -> Option<String> {
    let results = after_brackets(params.trim_start())?.trim();
    let results = match results.starts_with('(') {
        true => inside_brackets(results)?,
        false => results.strip_suffix('{').unwrap_or(results),
    };
    let parts = split_list(results);
    // `(server *Server, err error)`, `(a, b *Server)`
    let named = |part: &str| {
        let (name, ty) = part.split_once(char::is_whitespace)?;
        let is_name = name.chars().all(|c| c.is_alphanumeric() || c == '_') && !is_word_of_type(name) && name != "map";
        is_name.then(|| ty.trim().to_string())
    };
    let has_names = parts.iter().any(|part| named(part).is_some());
    let mut types: Vec<String> = Vec::new();
    for at in 0..parts.len() {
        let ty = if has_names { parts[at..].iter().find_map(|part| named(part)) } else { Some(parts[at].to_string()) };
        types.push(written_type(&ty.unwrap_or_default()));
    }
    while types.last().is_some_and(String::is_empty) {
        types.pop();
    }
    Some(types.join(","))
}

/// The text behind the bracket that closes the one at the start.
fn after_brackets(text: &str) -> Option<&str> {
    Some(&text[closing(text)? + 1..])
}

fn inside_brackets(text: &str) -> Option<&str> {
    Some(&text[1..closing(text)?])
}

fn closing(text: &str) -> Option<usize> {
    if !text.starts_with(['(', '[', '{']) {
        return None;
    }
    let mut depth = 0i32;
    text.bytes().position(|b| {
        depth += i32::from(matches!(b, b'(' | b'[' | b'{')) - i32::from(matches!(b, b')' | b']' | b'}'));
        depth == 0
    })
}

fn split_list(list: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let (mut depth, mut from) = (0i32, 0);
    for (at, b) in list.bytes().enumerate() {
        depth += i32::from(matches!(b, b'(' | b'[' | b'{')) - i32::from(matches!(b, b')' | b']' | b'}'));
        if b == b',' && depth == 0 {
            parts.push(list[from..at].trim());
            from = at + 1;
        }
    }
    let last = list[from..].trim();
    if !last.is_empty() || from > 0 {
        parts.push(last);
    }
    parts
}

/// A word that starts a type and is no name of one.
fn is_word_of_type(word: &str) -> bool {
    matches!(word, "chan" | "func" | "interface" | "struct")
}

fn is_builtin(ty: &str) -> bool {
    matches!(
        ty,
        "any" | "bool" | "byte" | "comparable" | "complex64" | "complex128" | "error" | "float32" | "float64" | "int" | "int8"
            | "int16" | "int32" | "int64" | "rune" | "string" | "uint" | "uint8" | "uint16" | "uint32" | "uint64" | "uintptr"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn written_types() {
        for (raw, ty) in [
            ("*Server", "Server"),
            ("caddyhttp.Handler", "caddyhttp/Handler"),
            ("[]*labels.Label", "[]labels/Label"),
            ("[4]Point", "[]Point"),
            ("map[string][]Route", "[][]Route"),
            ("map[[2]int]*T", "[]T"),
            ("chan Event", "<-Event"),
            ("<-chan *Event", "<-Event"),
            ("chan<- Event", "<-Event"),
            ("channel", "channel"),
            ("atomic.Pointer[Config]", "atomic/Pointer<>"),
            ("(*Config)", "Config"),
            ("string", ""),
            ("[]byte", ""),
            ("func(a int) *Server", "(Server)"),
            ("[]func() (*Server, func(), error)", "[](Server,())"),
            ("func(a int)", "()"),
            ("interface{ Flush() }", ""),
            ("error", ""),
        ] {
            assert_eq!(written_type(raw), ty, "{raw}");
        }
        let text = "struct {\n\tname string\n}";
        assert_eq!(written_type(&format!("[]{text}")), format!("[]{}", anonymous_struct(text)));
    }

    #[test]
    fn results() {
        assert_eq!((nth("Server,(A,B),Client", 2), nth("Server", 1), nth(",Client", 1)), ("Client", "", "Client"));
        for (sig, types) in [
            ("func NewServer(cfg *Config) (*Server, error)", Some("Server")),
            ("func (s *Server) Client() *http.Client", Some("http/Client")),
            ("func Pipe() (*Reader, *Writer)", Some("Reader,Writer")),
            ("func Load() (error, *Config)", Some(",Config")),
            ("func Open(f func(a int) error) (db, old *DB, err error)", Some("DB,DB")),
            ("func Groups() (groups map[string]*Group, err error)", Some("[]Group")),
            ("func Values[K comparable, V any](m map[K]V) []V", Some("[]V")),
            ("func Done() <-chan struct{}", Some("<-struct_")),
            ("func (s *Server) Stop()", None),
            ("func Name() string", None),
            ("func Flush() func(a, b *Server)", Some("()")),
        ] {
            let found = result_types(sig);
            match types {
                Some(start) if start.ends_with("struct_") => assert!(found.is_some_and(|found| found.starts_with(start)), "{sig}"),
                _ => assert_eq!(found.as_deref(), types, "{sig}"),
            }
        }
    }
}
