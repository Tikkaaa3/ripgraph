//! Tells the Kotlin overloads of a call apart by the arguments that show their type.
//!
//! The parser records an argument as a letter (`Shape`), with the name in front when it is given by name:
//! `client.post("/users", block = { .. })` has `S,block=L0`.

/// Before the arguments of a Kotlin call in `ParsedCall::labels`.
pub(crate) const KOTLIN_ARGS: &str = "@kargs:";

/// What an argument shows of its type. All other arguments are `?`.
const TEXT: &str = "S";
const INT: &str = "I";
const LONG: &str = "J";
const DOUBLE: &str = "D";
const FLOAT: &str = "F";
const BOOLEAN: &str = "B";
const CHAR: &str = "C";
/// Before the number of the parameters that a lambda names: `L2` for `{ a, b -> .. }`.
const LAMBDA: char = 'L';
/// The same for a lambda after the brackets, which the last parameter takes.
const LAST_LAMBDA: char = '>';
/// Before the class that a call makes one of: `+Url` for `Url("..")`.
const MADE: char = '+';
/// Before the type of a variable: `:Url` for `url` of a `fun load(url: Url)`.
const TYPED: char = ':';

/// The letter of a literal by its node in the syntax tree and its text.
pub(crate) fn shape(kind: &str, text: &str) -> &'static str {
    match kind {
        "string_literal" | "multiline_string_literal" => TEXT,
        "number_literal" if text.ends_with('L') => LONG,
        "number_literal" if !text.ends_with(['u', 'U']) => INT,
        "float_literal" if text.ends_with(['f', 'F']) => FLOAT,
        "float_literal" => DOUBLE,
        "character_literal" => CHAR,
        "identifier" | "boolean_literal" if matches!(text, "true" | "false") => BOOLEAN,
        "anonymous_function" => "L",
        _ => "?",
    }
}

pub(crate) fn lambda_shape(is_last: bool, names: usize) -> String {
    format!("{}{names}", if is_last { LAST_LAMBDA } else { LAMBDA })
}

/// The class that a call makes one of, by what it calls: `Url` or `web.Url`. By the naming rules of Kotlin no function
/// has such a name, unless it gives a thing of that type.
pub(crate) fn made(called: &str) -> Option<String> {
    let name = called.rsplit('.').next()?;
    let is_class = name.starts_with(|c: char| c.is_ascii_uppercase()) && name.contains(|c: char| c.is_ascii_lowercase());
    is_class.then(|| format!("{MADE}{name}"))
}

/// The argument for a variable with this type, when that is a plain name.
pub(crate) fn typed(ty: &str) -> Option<String> {
    let ty = ty.trim_end_matches('?');
    let is_name = ty.starts_with(|c: char| c.is_ascii_uppercase()) && ty.contains(|c: char| c.is_ascii_lowercase());
    (is_name && ty.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')).then(|| format!("{TYPED}{ty}"))
}

/// What the name of a parameter's type is in the repo.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum TypeIs {
    /// A class: no literal is one.
    Class,
    /// A lambda can be a `fun interface`.
    Interface,
    /// Another name for some type, or nothing is known.
    Unknown,
}

/// How a literal fits a parameter.
#[derive(Clone, Copy, PartialEq)]
enum Fit {
    No,
    Maybe,
    Exact,
}

/// The parameters of a function: `urlString:String,block:>0=`, and `…` at the end when the signature is cut.
/// `>1` is a function type with one parameter, `~` one of the function's type variables, `*` stands before a `vararg` and `=` behind
/// a parameter that can be left out.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct KotlinParams(Box<str>);

const CUT: &str = "…";

struct Param<'p> {
    name: &'p str,
    ty: &'p str,
    is_vararg: bool,
    is_needed: bool,
}

impl<'p> Param<'p> {
    fn of(code: &'p str) -> Option<Self> {
        let (name, ty) = code.split_once(':')?;
        let is_vararg = name.starts_with('*');
        let is_needed = !is_vararg && !ty.ends_with('=');
        Some(Param { name: name.trim_start_matches('*'), ty: ty.trim_end_matches('='), is_vararg, is_needed })
    }
}

/// The names that `typealias Handler = suspend Route.() -> Unit` gives to function types and basic types, with the code
/// of the type: `>0`.
#[derive(Default)]
pub(crate) struct KotlinAliases(std::collections::HashMap<String, Option<Box<str>>>);

impl KotlinAliases {
    pub(crate) fn add(&mut self, signature: &str) {
        let Some((name, ty)) = signature.split_once("typealias ").and_then(|(_, alias)| alias.split_once('=')) else { return };
        let name = name.split('<').next().unwrap_or(name).trim();
        let code = Some(type_code(ty, "")).filter(|code| code.starts_with('>') || is_built_in(code)).map(Box::from);
        let known = self.0.entry(name.to_string()).or_insert_with(|| code.clone());
        // Two files give it to different types.
        if *known != code {
            *known = None;
        }
    }

    fn code<'t>(&'t self, ty: &'t str) -> &'t str {
        self.0.get(ty).and_then(|code| code.as_deref()).unwrap_or(ty)
    }
}

impl KotlinParams {
    /// From a signature with the type variables of the function, if it has any (`fun <T> `).
    pub(crate) fn of(signature: &str, aliases: &KotlinAliases) -> Option<KotlinParams> {
        let from_name = crate::store::kotlin_from_name(signature)?;
        let head = &signature[..signature.len() - from_name.len()];
        // The defaults of these stand where they are declared first.
        let is_version = head.split(' ').any(|word| matches!(word, "actual" | "override"));
        let (list, is_whole) = listed(from_name.split_once('(')?.1);
        let mut out = String::new();
        for (param, has_default) in list {
            let Some((before, ty)) = param.split_once(':') else { break };
            let name = before.trim_end().rsplit(' ').next()?;
            if !out.is_empty() {
                out.push(',');
            }
            if before.split(' ').any(|word| word == "vararg") {
                out.push('*');
            }
            out.push_str(name);
            out.push(':');
            out.push_str(aliases.code(type_code(ty, head)));
            if has_default || is_version {
                out.push('=');
            }
        }
        if !is_whole {
            out.push(',');
            out.push_str(CUT);
        }
        Some(KotlinParams(out.into()))
    }

    /// How many of the arguments show the type of their parameter, and whether all do and no parameter gets none.
    /// `None` when one cannot be given for it, or when a parameter that needs one gets none.
    pub(crate) fn fitting(&self, args: &str, what: impl Fn(&str) -> TypeIs) -> Option<(usize, bool)> {
        let mut params: Vec<Param> = self.0.split(',').filter_map(Param::of).collect();
        let is_whole = !self.0.ends_with(CUT);
        if !is_whole {
            // The cut can be in the last one.
            params.pop();
        }
        let many = params.iter().position(|param| param.is_vararg);
        let (mut exact, mut given) = (0, 0);
        for (at, arg) in args.split(',').enumerate() {
            let (name, shape) = arg.split_once('=').map_or((None, arg), |(name, shape)| (Some(name), shape));
            let place = match name {
                Some(name) => {
                    let place = params.iter().position(|param| param.name == name);
                    if place.is_none() && is_whole {
                        return None;
                    }
                    place
                }
                None if shape.starts_with(LAST_LAMBDA) => params.len().checked_sub(1).filter(|_| is_whole),
                None => Some(many.map_or(at, |many| at.min(many))),
            };
            given += 1;
            let Some(param) = place.and_then(|place| params.get_mut(place)) else { continue };
            param.is_needed = false;
            match fit(shape, param.ty, &what) {
                Fit::No => return None,
                Fit::Exact => exact += 1,
                Fit::Maybe => {}
            }
        }
        let is_full = is_whole && many.is_none() && exact == given && given == params.len();
        params.iter().all(|param| !param.is_needed).then_some((exact, is_full))
    }
}

/// The parameters up to the bracket that closes the list, each with whether it has a default value, and whether the
/// bracket is there.
fn listed(rest: &str) -> (Vec<(&str, bool)>, bool) {
    let mut out = Vec::new();
    let (mut depth, mut start, mut value) = (0i32, 0, None);
    let mut before = ' ';
    let mut quote = None;
    for (at, c) in rest.char_indices() {
        if let Some(open) = quote {
            quote = Some(open).filter(|open| c != *open || before == '\\');
            before = if before == '\\' { ' ' } else { c };
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '>' if before == '-' => {}
            '(' | '<' | '[' | '{' => depth += 1,
            '>' | ']' | '}' | ')' if depth > 0 => depth -= 1,
            ')' | ',' if depth == 0 => {
                let param = rest[start..value.unwrap_or(at)].trim();
                if !param.is_empty() {
                    out.push((param, value.is_some()));
                }
                (start, value) = (at + 1, None);
                if c == ')' {
                    return (out, true);
                }
            }
            '=' if depth == 0 && value.is_none() => value = Some(at),
            _ => {}
        }
        before = c;
    }
    out.push((rest[start..value.unwrap_or(rest.len())].trim(), value.is_some()));
    (out, false)
}

/// `>0` for `suspend Route.() -> Unit`, `~` for a `T` of `fun <T> `, `Entry` for `Map.Entry<K, V>?`.
fn type_code<'t>(ty: &'t str, head: &str) -> &'t str {
    if let Some(count) = parameter_count(ty).filter(|_| ty.contains("->")) {
        return [">0", ">1", ">2", ">3"].get(count).copied().unwrap_or(">");
    }
    let ty = ty.split('<').next().unwrap_or(ty).trim().trim_end_matches('?');
    let ty = ty.rsplit([' ', '.']).next().unwrap_or(ty);
    let is_variable = head.contains('<') && head.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|word| word == ty) && {
        let vars = head.split_once("fun <").map_or("", |(_, vars)| vars);
        vars.split(['<', ',']).any(|var| var.trim_start().trim_start_matches("reified ").split([':', '>', ' ']).next() == Some(ty))
    };
    if is_variable { "~" } else { ty }
}

/// Of a function type: one for `suspend Route.(Map<A, B>) -> Unit`.
fn parameter_count(ty: &str) -> Option<usize> {
    let ty = ty.trim().trim_end_matches('?');
    let (mut depth, mut start, mut count) = (0i32, 0, 0);
    for (at, c) in ty.char_indices() {
        match c {
            '>' if ty[..at].ends_with('-') => {}
            '(' | '<' => {
                if depth == 0 {
                    (start, count) = (at + 1, 0);
                }
                depth += 1;
            }
            ')' | '>' => {
                depth -= 1;
                let inner = ty[start..at].trim();
                if depth == 0 && c == ')' && ty[at + 1..].trim_start().starts_with("->") {
                    return Some(if inner.is_empty() { 0 } else { count + 1 - inner.ends_with(',') as usize });
                }
                // `((A) -> Unit)?`
                if depth == 0 && c == ')' && at + 1 == ty.len() {
                    return parameter_count(inner);
                }
            }
            ',' if depth == 1 => count += 1,
            _ => {}
        }
    }
    None
}

fn fit(shape: &str, ty: &str, what: impl Fn(&str) -> TypeIs) -> Fit {
    if let Some(class) = shape.strip_prefix(MADE) {
        // One of a class can be given for each type that is above the class.
        return match ty {
            _ if ty == class => Fit::Exact,
            _ if ty.starts_with('>') => Fit::No,
            _ if is_final(ty) => Fit::No,
            _ => Fit::Maybe,
        };
    }
    if let Some(class) = shape.strip_prefix(TYPED) {
        // Another name for a type, or the type variable of a class, can be anything.
        let is_basic = is_final(class);
        let is_class = is_basic || what(class) == TypeIs::Class;
        return match ty {
            _ if ty == class => Fit::Exact,
            _ if !is_class => Fit::Maybe,
            _ if ty.starts_with('>') || is_final(ty) => Fit::No,
            "~" | "Any" => Fit::Maybe,
            _ if is_basic && what(ty) == TypeIs::Class => Fit::No,
            _ => Fit::Maybe,
        };
    }
    let own = match shape {
        TEXT => "String",
        INT => "Int",
        LONG => "Long",
        DOUBLE => "Double",
        FLOAT => "Float",
        BOOLEAN => "Boolean",
        CHAR => "Char",
        _ if shape.starts_with([LAMBDA, LAST_LAMBDA]) => "",
        _ => return Fit::Maybe,
    };
    let is_lambda = own.is_empty();
    if let Some(takes) = ty.strip_prefix('>') {
        // A lambda that names no parameter can have one, `it`.
        return match (shape[1..].parse::<u8>(), takes.parse::<u8>()) {
            _ if !is_lambda => Fit::No,
            (Ok(0), Ok(takes)) if takes > 1 => Fit::No,
            (Ok(names), Ok(takes)) if names > 0 && names != takes => Fit::No,
            _ => Fit::Maybe,
        };
    }
    if ty == own {
        return Fit::Exact;
    }
    match ty {
        "~" | "Any" | "Comparable" | "Serializable" => Fit::Maybe,
        "CharSequence" if shape == TEXT => Fit::Maybe,
        "Number" if matches!(shape, INT | LONG | DOUBLE | FLOAT) => Fit::Maybe,
        "Long" | "Short" | "Byte" | "UInt" | "ULong" | "UShort" | "UByte" if shape == INT => Fit::Maybe,
        _ if is_built_in(ty) => Fit::No,
        _ => match what(ty) {
            TypeIs::Class => Fit::No,
            TypeIs::Interface if !is_lambda => Fit::No,
            _ => Fit::Maybe,
        },
    }
}

/// The types of Kotlin that no lambda is, and a literal only if it has that type.
fn is_built_in(ty: &str) -> bool {
    let is_open = matches!(
        ty,
        "CharSequence" | "Number" | "List" | "MutableList" | "Set" | "MutableSet" | "Map" | "MutableMap" | "Collection" | "Iterable"
            | "Sequence" | "Throwable"
    );
    is_open || is_final(ty)
}

/// Those that no class is below.
fn is_final(ty: &str) -> bool {
    matches!(
        ty,
        "String" | "Int" | "Long" | "Short" | "Byte" | "UInt" | "ULong" | "UShort" | "UByte" | "Double" | "Float" | "Boolean" | "Char"
            | "Array" | "ByteArray" | "CharArray" | "IntArray" | "LongArray" | "Pair" | "Regex"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fitting(signature: &str, args: &str) -> Option<usize> {
        let what = |ty: &str| match ty {
            "Url" | "Builder" => TypeIs::Class,
            "Listener" => TypeIs::Interface,
            _ => TypeIs::Unknown,
        };
        KotlinParams::of(signature, &KotlinAliases::default()).unwrap().fitting(args, what).map(|(exact, _)| exact)
    }

    #[test]
    fn parameters_of_a_signature() {
        let mut aliases = KotlinAliases::default();
        for alias in ["public typealias Handler = suspend Route.(Int) -> Unit", "typealias Id=Int", "typealias Two = Int", "typealias Two = Long"] {
            aliases.add(alias);
        }
        let code = |signature: &str| KotlinParams::of(signature, &aliases).unwrap().0.to_string();
        assert_eq!(code("fun f(id: Id?, handler: Handler, two: Two)"), "id:Int,handler:>1,two:Two");
        assert_eq!(code("fun Client.post( urlString: String, block: Builder.() -> Unit ="), "urlString:String,block:>0=,…");
        assert_eq!(code("inline fun <reified T : Any> Route.get(vararg paths: kotlin.String?, body: T): Route"), "*paths:String,body:~");
        assert_eq!(code("fun f(sep: Char = ',', at: Map<String, (Int) -> Unit> = m(1, 2))"), "sep:Char=,at:Map=");
        assert_eq!(code("fun f()"), "");
    }

    #[test]
    fn a_literal_fits_its_own_type_best() {
        assert_eq!(fitting("fun post(url: String, body: Any)", "S,?"), Some(1));
        assert_eq!(fitting("fun post(url: Url, body: Any)", "S,?"), None);
        assert_eq!(fitting("fun <T> post(url: T)", "S"), Some(0));
        assert_eq!(fitting("fun post(url: Path)", "S"), Some(0));
        assert_eq!(fitting("fun post(url: () -> String)", "S"), None);
        assert_eq!(fitting("fun wait(ms: Long)", "I"), Some(0));
        assert_eq!(fitting("fun wait(seconds: Double)", "I"), None);
    }

    #[test]
    fn a_lambda_is_no_object_of_a_class() {
        assert_eq!(fitting("fun post(builder: Builder)", ">"), None);
        assert_eq!(fitting("fun post(block: Builder.() -> Unit)", ">"), Some(0));
        assert_eq!(fitting("fun post(url: Any, block: Builder.() -> Unit =", ">"), None);
        assert_eq!(fitting("fun post(to: Listener)", "L"), Some(0));
        assert_eq!(fitting("fun post(url: String, handler: Handler)", "S,>"), Some(1));
        assert_eq!(fitting("fun post(url: String, handler: Handler)", "S,>2"), Some(1));
    }

    #[test]
    fn a_lambda_names_the_parameters_of_its_type() {
        let takes = |ty: &str| ["L0", "L1", "L2", "L"].map(|lambda| fitting(&format!("fun f(a: {ty})"), lambda).is_some());
        assert_eq!(takes("suspend Route.() -> Unit"), [true, false, false, true]);
        assert_eq!(takes("(Map<Int, (Int) -> Int>) -> Unit"), [true, true, false, true]);
        assert_eq!(takes("(a: Int, List<Int>) -> (Int) -> Unit"), [false, false, true, true]);
        assert_eq!(takes("((Int, Int,) -> Unit)?"), [false, false, true, true]);
        assert_eq!(takes("Page<Int>.(Int) -> Unit"), [true, true, false, true]);
    }

    #[test]
    fn a_named_argument_needs_the_parameter() {
        assert_eq!(fitting("fun post(url: String, body: Any)", "body=S,url=S"), Some(1));
        assert_eq!(fitting("fun post(url: Url, body: Any)", "+Url,+Page"), Some(1));
        assert_eq!(fitting("fun post(url: String, body: Any)", "+Url,+Page"), None);
        assert_eq!(fitting("fun fail(error: Throwable, all: List<Int>)", "+Exception,+ArrayList"), Some(0));
        assert_eq!(fitting("fun post(url: String, body: Any = 1)", "body=?"), None);
        assert_eq!(fitting("override fun post(url: String, body: Any)", "body=?"), Some(0));
        assert_eq!(fitting("fun post(url: String)", "to=?"), None);
        // The name can be in the part that is cut off.
        assert_eq!(fitting("fun post(url: String, block: () -> Unit =", "S,to=?"), Some(1));
    }

    #[test]
    fn a_variable_is_of_its_type() {
        assert_eq!(fitting("fun write(url: Url)", ":Url"), Some(1));
        assert_eq!(fitting("fun write(bytes: ByteArray)", ":Url"), None);
        assert_eq!(fitting("fun write(url: Url)", ":String"), None);
        // A class can be below another one, and a `Listener` or a `Name` can be a text.
        assert_eq!(fitting("fun write(path: Path)", ":Url"), Some(0));
        assert_eq!(fitting("fun write(text: String)", ":Listener"), Some(0));
        assert_eq!(fitting("fun write(text: String)", ":Name"), Some(0));
        assert_eq!(fitting("fun <T> write(it: T)", ":String"), Some(0));
        assert_eq!([typed("Url?"), typed("List<Url>"), typed("@path:url"), typed("URL")], [Some(":Url".to_string()), None, None, None]);
    }

    #[test]
    fn a_vararg_takes_all_the_rest() {
        assert_eq!(fitting("fun of(vararg names: String)", "S,S,S"), Some(3));
        assert_eq!(fitting("fun of(first: Int, vararg names: String)", "S,S"), None);
    }
}
