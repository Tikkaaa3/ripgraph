//! Picks the Java overload a call means from the types its arguments show.
//!
//! The parser records each argument as a hint: a simple type name with its array dimensions
//! (`String[]`, `long`), or `?` when the call does not show one. An overload is picked only when
//! it is the one the arguments leave possible, or when it is applicable and at least as specific
//! as every other possible one, as the language chooses. Otherwise there is no pick.

/// A method's parameter types: simple names with array dimensions, type variables with a bound
/// replaced by it. The last one of a varargs method is its array type.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct JavaParams {
    types: Vec<String>,
    varargs: bool,
}

impl JavaParams {
    /// Whether a method with these parameters and one with `other`'s can be the same method in a
    /// class and its subclass: equal types, where a type variable may stand for any class.
    pub(crate) fn may_override(&self, other: &JavaParams) -> bool {
        self.types.len() == other.types.len()
            && self.types.iter().zip(&other.types).all(|(a, b)| {
                let ((ea, da), (eb, db)) = (split_dims(a), split_dims(b));
                a == b || da == db && (is_type_var(ea) || is_type_var(eb))
            })
    }
}

/// How an argument fits a parameter, worst to best.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
enum Fit {
    No,
    /// Not known to fit, not known to fail: an unknown argument or an unrelated-looking class.
    Maybe,
    /// Applicable only after boxing or unboxing, which Java tries second.
    Boxed,
    Applicable,
    Exact,
}

/// A type parameter name (`T`, `E2`).
pub(crate) fn is_type_var(s: &str) -> bool {
    !s.is_empty() && s.len() <= 2 && s.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

/// `ty` without type arguments, annotations and package: `java.util.Map<K, V>[]` is `Map[]`.
/// `None` when it names no type (`var`) or a type variable, which says nothing about an overload.
pub(crate) fn hint_of_type(ty: &str, extra_dims: usize) -> Option<String> {
    let mut plain = String::with_capacity(ty.len());
    let mut angle = 0i32;
    for word in ty.split_whitespace().filter(|w| !w.starts_with('@')) {
        for c in word.chars() {
            match c {
                '<' => angle += 1,
                '>' => angle -= 1,
                _ if angle == 0 => plain.push(c),
                _ => {}
            }
        }
    }
    let (elem, dims) = split_dims(&plain);
    let elem = elem.rsplit('.').next().unwrap_or(elem);
    let named = !elem.is_empty()
        && elem != "var"
        && !is_type_var(elem)
        && elem.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$');
    named.then(|| format!("{elem}{}", "[]".repeat(dims + extra_dims)))
}

fn split_dims(ty: &str) -> (&str, usize) {
    match ty.find('[') {
        Some(i) => (&ty[..i], ty[i..].matches('[').count()),
        None => (ty, 0),
    }
}

/// The parameter types in a method signature (`public B set(final String s, int.. n)`), `None`
/// when it cannot be read.
pub(crate) fn param_types(sig: &str) -> Option<JavaParams> {
    let open = sig.find('(')?;
    let mut depth = 0i32;
    let close = sig[open..].char_indices().find_map(|(i, c)| {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        (c == ')' && depth == 0).then_some(open + i)
    })?;
    let bounds = type_var_bounds(&sig[..open]);
    let mut types = Vec::new();
    let mut varargs = false;
    for p in split_top_level(&sig[open + 1..close]) {
        let words: Vec<&str> =
            p.split_whitespace().filter(|w| !w.starts_with('@') && *w != "final").collect();
        let (name, ty) = words.split_last()?;
        if ty.is_empty() {
            return None;
        }
        // `String xs[]`: dimensions after the name.
        let name_dims = name.matches('[').count();
        let ty = ty.join("");
        varargs = ty.ends_with("...");
        let (elem, dims) = split_dims(ty.trim_end_matches('.'));
        let elem = elem.rsplit('.').next().unwrap_or(elem);
        let elem = bounds.iter().find(|(v, _)| v == elem).map_or(elem, |(_, b)| b.as_str());
        types.push(format!("{elem}{}", "[]".repeat(dims + name_dims + usize::from(varargs))));
    }
    Some(JavaParams { types, varargs })
}

/// The parts of a parameter or type-parameter list, with type arguments removed.
fn split_top_level(list: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut angle = 0i32;
    for c in list.chars() {
        match c {
            '<' => angle += 1,
            '>' => angle -= 1,
            ',' if angle == 0 => out.push(std::mem::take(&mut cur)),
            _ if angle == 0 => cur.push(c),
            _ => {}
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur);
    }
    out
}

/// `<E extends Comparable<? super E>, F>` in a method's head gives `[("E", "Comparable")]`.
fn type_var_bounds(head: &str) -> Vec<(String, String)> {
    let start = if head.starts_with('<') { Some(0) } else { head.find(" <").map(|i| i + 1) };
    let Some(start) = start else {
        return Vec::new();
    };
    let mut depth = 0i32;
    let Some(end) = head[start..].char_indices().find_map(|(i, c)| {
        match c {
            '<' => depth += 1,
            '>' => depth -= 1,
            _ => {}
        }
        (depth == 0).then_some(start + i)
    }) else {
        return Vec::new();
    };
    split_top_level(&head[start + 1..end])
        .iter()
        .filter_map(|e| {
            let (var, bound) = e.split_once(" extends ")?;
            let bound = bound.split('&').next()?.trim();
            let bound = bound.rsplit('.').next()?;
            (!bound.is_empty()).then(|| (var.trim().to_string(), bound.to_string()))
        })
        .collect()
}

/// In front of a hint from the tables of the JDK, which holds only if the repo has no class or method
/// of that name: `~Duration:Duration`, `~toFile():File`.
pub(crate) const JDK_HINT: char = '~';

/// The argument is what a method of the repo gives: `=FileTimes.toInstant`, or `=.toInstant` for one of
/// the calling class.
pub(crate) const RESULT_HINT: char = '=';

/// The type of a constant that a JDK class declares (`BigInteger.ZERO`, `Integer.MAX_VALUE`).
pub(crate) fn jdk_constant(class: &str, name: &str) -> Option<&'static str> {
    if !name.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_') && name != "NaN" {
        return None;
    }
    Some(match class {
        "Boolean" if matches!(name, "TRUE" | "FALSE") => "Boolean",
        "StandardCharsets" => "Charset",
        "Byte" | "Short" | "Character" | "Integer" | "Long" | "Float" | "Double" => match name {
            "SIZE" | "BYTES" => "int",
            "MIN_VALUE" | "MAX_VALUE" | "NaN" => unboxed(class)?,
            "POSITIVE_INFINITY" | "NEGATIVE_INFINITY" | "MIN_NORMAL" => unboxed(class)?,
            _ => return None,
        },
        // `BigDecimal.ROUND_UP` is an `int`.
        "BigDecimal" if matches!(name, "ZERO" | "ONE" | "TWO" | "TEN") => "BigDecimal",
        "BigInteger" if matches!(name, "ZERO" | "ONE" | "TWO" | "TEN") => "BigInteger",
        "Duration" if name == "ZERO" => "Duration",
        "Instant" if matches!(name, "EPOCH" | "MIN" | "MAX") => "Instant",
        "LocalDate" if matches!(name, "EPOCH" | "MIN" | "MAX") => "LocalDate",
        "LocalDateTime" if matches!(name, "MIN" | "MAX") => "LocalDateTime",
        "LocalTime" if matches!(name, "MIN" | "MAX" | "MIDNIGHT" | "NOON") => "LocalTime",
        "Locale" if !name.ends_with("_EXTENSION") => "Locale",
        "TimeUnit" => "TimeUnit",
        _ => return None,
    })
}

/// The type of `x.name()`: one that every class of the JDK with that method returns, or that of
/// the class of `x`.
pub(crate) fn jdk_result(class: Option<&str>, name: &str) -> Option<&'static str> {
    Some(match name {
        "toString" => "String",
        "hashCode" | "intValue" => "int",
        "longValue" | "toEpochMilli" | "getEpochSecond" | "toEpochSecond" | "toMillis" | "toNanos" | "toSeconds" => "long",
        "doubleValue" => "double",
        "floatValue" => "float",
        "booleanValue" | "isEmpty" | "hasNext" => "boolean",
        "byteValue" => "byte",
        "shortValue" => "short",
        "charValue" => "char",
        "toCharArray" => "char[]",
        "toByteArray" | "getBytes" => "byte[]",
        "toPath" => "Path",
        "toInstant" => "Instant",
        "toFile" => "File",
        "getTime" if class == Some("Date") => "long",
        "getTime" if class.is_some_and(|c| matches!(c, "Calendar" | "GregorianCalendar")) => "Date",
        "getTimeInMillis" => "long",
        _ => return None,
    })
}

const PRIMITIVES: &[&str] = &["byte", "short", "char", "int", "long", "float", "double", "boolean"];

fn is_primitive(t: &str) -> bool {
    PRIMITIVES.contains(&t)
}

/// Widening primitive conversions (`int` to `long`).
fn widens(from: &str, to: &str) -> bool {
    match from {
        "byte" => matches!(to, "short" | "int" | "long" | "float" | "double"),
        "short" | "char" => matches!(to, "int" | "long" | "float" | "double"),
        "int" => matches!(to, "long" | "float" | "double"),
        "long" => matches!(to, "float" | "double"),
        "float" => to == "double",
        _ => false,
    }
}

fn unboxed(t: &str) -> Option<&'static str> {
    Some(match t {
        "Byte" => "byte",
        "Short" => "short",
        "Character" => "char",
        "Integer" => "int",
        "Long" => "long",
        "Float" => "float",
        "Double" => "double",
        "Boolean" => "boolean",
        _ => return None,
    })
}

/// Direct supertypes of common JDK classes, among the types listed here. A pair of listed types
/// with no path between them is not a subtype pair.
const JDK_SUPERTYPES: &[(&str, &[&str])] = &[
    ("ArrayDeque", &["Deque"]),
    ("ArrayList", &["List"]),
    ("AtomicInteger", &["Number"]),
    ("AtomicLong", &["Number"]),
    ("BigDecimal", &["Number"]),
    ("BigInteger", &["Number"]),
    ("BufferedInputStream", &["FilterInputStream"]),
    ("BufferedOutputStream", &["FilterOutputStream"]),
    ("BufferedReader", &["Reader"]),
    ("BufferedWriter", &["Writer"]),
    ("ByteArrayInputStream", &["InputStream"]),
    ("ByteArrayOutputStream", &["OutputStream"]),
    ("ByteBuffer", &[]),
    ("Calendar", &[]),
    ("CharArrayReader", &["Reader"]),
    ("CharArrayWriter", &["Writer"]),
    ("CharBuffer", &["CharSequence"]),
    ("CharSequence", &[]),
    ("Charset", &[]),
    ("Class", &[]),
    ("Collection", &["Iterable"]),
    ("ConcurrentHashMap", &["ConcurrentMap"]),
    ("ConcurrentMap", &["Map"]),
    ("DataInputStream", &["FilterInputStream"]),
    ("DataOutputStream", &["FilterOutputStream"]),
    ("Date", &[]),
    ("Deque", &["Queue"]),
    ("Duration", &[]),
    ("EnumMap", &["Map"]),
    ("EnumSet", &["Set"]),
    ("Error", &["Throwable"]),
    ("Exception", &["Throwable"]),
    ("File", &[]),
    ("FileInputStream", &["InputStream"]),
    ("FileOutputStream", &["OutputStream"]),
    ("FileReader", &["InputStreamReader"]),
    ("FileWriter", &["OutputStreamWriter"]),
    ("FilterInputStream", &["InputStream"]),
    ("FilterOutputStream", &["OutputStream"]),
    ("FilterReader", &["Reader"]),
    ("FilterWriter", &["Writer"]),
    ("Future", &[]),
    ("GZIPInputStream", &["FilterInputStream"]),
    ("GZIPOutputStream", &["FilterOutputStream"]),
    ("GregorianCalendar", &["Calendar"]),
    ("HashMap", &["Map"]),
    ("HashSet", &["Set"]),
    ("IOException", &["Exception"]),
    ("InputStream", &[]),
    ("InputStreamReader", &["Reader"]),
    ("Instant", &[]),
    ("Iterable", &[]),
    ("Iterator", &[]),
    ("LinkedHashMap", &["HashMap"]),
    ("LinkedHashSet", &["HashSet"]),
    ("LinkedList", &["List", "Deque"]),
    ("List", &["Collection"]),
    ("ListIterator", &["Iterator"]),
    ("Locale", &[]),
    ("Map", &[]),
    ("NavigableMap", &["SortedMap"]),
    ("NavigableSet", &["SortedSet"]),
    ("Number", &[]),
    ("ObjectInputStream", &["InputStream"]),
    ("ObjectOutputStream", &["OutputStream"]),
    ("Optional", &[]),
    ("OutputStream", &[]),
    ("OutputStreamWriter", &["Writer"]),
    ("Path", &["Iterable"]),
    ("Pattern", &[]),
    ("PrintStream", &["FilterOutputStream"]),
    ("PrintWriter", &["Writer"]),
    ("PriorityQueue", &["Queue"]),
    ("PushbackInputStream", &["FilterInputStream"]),
    ("PushbackReader", &["FilterReader"]),
    ("Queue", &["Collection"]),
    ("Random", &[]),
    ("Reader", &[]),
    ("RuntimeException", &["Exception"]),
    ("Set", &["Collection"]),
    ("SortedMap", &["Map"]),
    ("SortedSet", &["Set"]),
    ("Stream", &[]),
    ("StringBuffer", &["CharSequence"]),
    ("StringBuilder", &["CharSequence"]),
    ("StringReader", &["Reader"]),
    ("StringWriter", &["Writer"]),
    ("Thread", &[]),
    ("Throwable", &[]),
    ("TimeUnit", &[]),
    ("TimeZone", &[]),
    ("TreeMap", &["NavigableMap"]),
    ("TreeSet", &["NavigableSet"]),
    ("URI", &[]),
    ("URL", &[]),
    ("UUID", &[]),
    ("Vector", &["List"]),
    ("Writer", &[]),
];

/// JDK interfaces that extend no type of [`JDK_SUPERTYPES`]. Which listed classes implement them
/// is not recorded, so they end a chain but never rule one out.
const JDK_INTERFACES: &[&str] =
    &["AutoCloseable", "Callable", "Cloneable", "Closeable", "Comparable", "Comparator", "Flushable", "Object", "Runnable", "Serializable"];

fn jdk_supertypes(t: &str) -> Option<&'static [&'static str]> {
    JDK_SUPERTYPES.binary_search_by(|e| e.0.cmp(t)).ok().map(|i| JDK_SUPERTYPES[i].1)
}

/// The class relations a pick may use.
pub(crate) struct JavaTypes<'a> {
    /// Declared supertypes of a repo class by simple name.
    pub(crate) supertypes: &'a dyn Fn(&str) -> Option<&'a Vec<&'a str>>,
    pub(crate) is_repo_class: &'a dyn Fn(&str) -> bool,
}

impl JavaTypes<'_> {
    /// Whether class `sub` is a `sup`; `None` when the declarations at hand do not tell.
    fn is_subtype(&self, sub: &str, sup: &str) -> Option<bool> {
        let mut seen = vec![sub];
        let mut next = 0;
        let mut complete = true;
        while let Some(&cur) = seen.get(next) {
            next += 1;
            let repo = (self.supertypes)(cur);
            let jdk = jdk_supertypes(cur);
            complete &=
                repo.is_some() || jdk.is_some() || JDK_INTERFACES.contains(&cur) || (self.is_repo_class)(cur);
            for &s in repo.into_iter().flatten().chain(jdk.into_iter().flatten()) {
                if s == sup {
                    return Some(true);
                }
                if !seen.contains(&s) {
                    seen.push(s);
                }
            }
            if seen.len() > 64 {
                return None;
            }
        }
        (complete && (jdk_supertypes(sup).is_some() || (self.is_repo_class)(sup))).then_some(false)
    }

    /// How a shown argument type fits a parameter type.
    fn fit(&self, arg: &str, param: &str) -> Fit {
        if arg == "?" {
            return Fit::Maybe;
        }
        if arg == param {
            return Fit::Exact;
        }
        let (a, a_dims) = split_dims(arg);
        let (p, p_dims) = split_dims(param);
        let any_class = p == "Object" || is_type_var(p);
        if a_dims < p_dims {
            return Fit::No;
        }
        if a_dims > p_dims {
            // An array is an `Object`, and `String[][]` an `Object[]`.
            let fits = any_class || (p_dims == 0 && matches!(p, "Cloneable" | "Serializable"));
            return if fits { Fit::Applicable } else { Fit::No };
        }
        let array = a_dims > 0;
        match (is_primitive(a), is_primitive(p)) {
            (true, true) if !array && widens(a, p) => return Fit::Applicable,
            (true, true) => return Fit::No,
            (true, false) | (false, true) if array => return Fit::No,
            (true, false) => {
                let boxes = any_class
                    || unboxed(p) == Some(a)
                    || matches!(p, "Comparable" | "Serializable")
                    || p == "Number" && !matches!(a, "char" | "boolean");
                return if boxes { Fit::Boxed } else { Fit::No };
            }
            (false, true) => {
                return match unboxed(a) {
                    Some(u) if u == p || widens(u, p) => Fit::Boxed,
                    // `Object o` passed to an `int` does not compile, nor does any other class.
                    _ => Fit::No,
                };
            }
            (false, false) => {}
        }
        if any_class {
            return Fit::Applicable;
        }
        if a == "String" || unboxed(a).is_some() {
            let fits = matches!(p, "Comparable" | "Serializable")
                || a == "String" && p == "CharSequence"
                || p == "Number" && !matches!(a, "String" | "Character" | "Boolean");
            return if fits { Fit::Applicable } else { Fit::No };
        }
        // `String` and the boxes are final: no other class is one.
        if p == "String" || unboxed(p).is_some() {
            return Fit::No;
        }
        match self.is_subtype(a, p) {
            Some(true) => Fit::Applicable,
            Some(false) => Fit::No,
            None => Fit::Maybe,
        }
    }

    /// Whether every argument of parameter type `a` also fits parameter type `b`.
    fn as_specific(&self, a: &str, b: &str) -> bool {
        a == b || matches!(self.fit(a, b), Fit::Applicable | Fit::Exact) || {
            // A type variable's own arrays: `T[]` fits `Object[]`.
            let ((ea, da), (eb, db)) = (split_dims(a), split_dims(b));
            is_type_var(ea) && da == db && (eb == "Object" || is_type_var(eb))
        }
    }

    /// The index of the overload in `cands` that `hints` (`?` unknown) prove.
    pub(crate) fn pick(&self, cands: &[Option<&JavaParams>], hints: &[&str]) -> Option<usize> {
        struct Cand<'p> {
            index: usize,
            params: Vec<&'p str>,
            fits: Vec<Fit>,
            expanded: bool,
        }
        let mut left: Vec<Cand> = Vec::new();
        for (index, params) in cands.iter().enumerate() {
            let params = (*params)?;
            let fits_of = |ps: &[&str]| -> Option<Vec<Fit>> {
                let fits: Vec<Fit> = hints.iter().zip(ps).map(|(h, p)| self.fit(h, p)).collect();
                (ps.len() == hints.len() && !fits.contains(&Fit::No)).then_some(fits)
            };
            let direct: Vec<&str> = params.types.iter().map(String::as_str).collect();
            if let Some(fits) = fits_of(&direct) {
                left.push(Cand { index, params: direct, fits, expanded: false });
                continue;
            }
            // `f(String... xs)` called with separate values.
            let Some((last, fixed)) = params.types.split_last().filter(|_| params.varargs) else {
                continue;
            };
            if hints.len() < fixed.len() {
                continue;
            }
            let elem = last.strip_suffix("[]").unwrap_or(last);
            let mut spread: Vec<&str> = fixed.iter().map(String::as_str).collect();
            spread.resize(hints.len(), elem);
            if let Some(fits) = fits_of(&spread) {
                left.push(Cand { index, params: spread, fits, expanded: true });
            }
        }
        // Java looks for an applicable method without boxing first, then with it, then with a
        // spread varargs list, and stops at the first step that has one.
        let all_at_least = |c: &Cand, f: Fit| !c.expanded && c.fits.iter().all(|x| *x >= f);
        if left.iter().any(|c| all_at_least(c, Fit::Applicable)) {
            left.retain(|c| !c.expanded && !c.fits.contains(&Fit::Boxed));
        } else if left.iter().any(|c| all_at_least(c, Fit::Boxed)) {
            left.retain(|c| !c.expanded);
        }
        if let [only] = left.as_slice() {
            return Some(only.index);
        }
        let mut proven = left.iter().filter(|c| {
            (0..hints.len()).all(|i| {
                let same = left.iter().all(|o| o.params[i] == c.params[i]);
                same || c.fits[i] == Fit::Exact
                    || c.fits[i] >= Fit::Boxed
                        && left.iter().all(|o| self.as_specific(c.params[i], o.params[i]))
            })
        });
        match (proven.next(), proven.next()) {
            (Some(c), None) => Some(c.index),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    const REPO: &[&str] = &["Widget", "SmallWidget", "NotWidget", "Gadget"];

    fn pick(sigs: &[&str], hints: &str) -> Option<usize> {
        let supertypes: HashMap<&str, Vec<&str>> =
            HashMap::from([("SmallWidget", vec!["Widget"]), ("Reader", vec!["Closeable"])]);
        let types = JavaTypes { supertypes: &|c| supertypes.get(c), is_repo_class: &|c| REPO.contains(&c) };
        let params: Vec<JavaParams> = sigs.iter().map(|s| param_types(s).unwrap()).collect();
        let cands: Vec<Option<&JavaParams>> = params.iter().map(Some).collect();
        types.pick(&cands, &hints.split(',').collect::<Vec<_>>())
    }

    #[test]
    fn jdk_table_is_sorted_and_closed() {
        assert!(JDK_SUPERTYPES.windows(2).all(|w| w[0].0 < w[1].0));
        for (_, sups) in JDK_SUPERTYPES {
            assert!(sups.iter().all(|s| jdk_supertypes(s).is_some()), "{sups:?}");
        }
    }

    #[test]
    fn jdk_types_of_constants_and_results() {
        assert_eq!(jdk_constant("BigInteger", "ZERO"), Some("BigInteger"));
        assert_eq!(jdk_constant("Integer", "MAX_VALUE"), Some("int"));
        assert_eq!(jdk_constant("Long", "BYTES"), Some("int"));
        assert_eq!(jdk_constant("Integer", "TYPE"), None);
        assert_eq!(jdk_constant("BigDecimal", "ROUND_UP"), None);
        assert_eq!(jdk_constant("Locale", "PRIVATE_USE_EXTENSION"), None);
        assert_eq!(jdk_constant("Widget", "ZERO"), None);
        assert_eq!(jdk_result(Some("Date"), "getTime"), Some("long"));
        assert_eq!(jdk_result(Some("Calendar"), "getTime"), Some("Date"));
        // Any class may have a `getTime`.
        assert_eq!(jdk_result(None, "getTime"), None);
        assert_eq!(jdk_result(None, "toString"), Some("String"));
    }

    #[test]
    fn reads_signatures() {
        let p = |s: &str| param_types(s).unwrap();
        assert_eq!(p("void f(final Map<String, List<A>> m, int... n)").types, ["Map", "int[]"]);
        assert!(p("void f(int... n)").varargs);
        assert_eq!(p("void f(String a[], java.util.List<T>[][] b)").types, ["String[]", "List[][]"]);
        assert_eq!(p("<E extends Comparable<? super E>> void f(E[] e, F f)").types, ["Comparable[]", "F"]);
        assert_eq!(p("void f()").types, Vec::<String>::new());
    }

    #[test]
    fn an_override_has_the_same_parameter_types() {
        let p = |s: &str| param_types(s).unwrap();
        assert!(p("f(T a, int b)").may_override(&p("f(String a, int b)")));
        assert!(!p("f(String a)").may_override(&p("f(CharSequence a)")));
        assert!(!p("f(T[] a)").may_override(&p("f(Iterable<T> a)")));
        assert!(!p("f(T a)").may_override(&p("f(T a, T b)")));
    }

    #[test]
    fn hints_keep_dimensions_and_drop_type_variables() {
        assert_eq!(hint_of_type("java.util.Map<K, V[]>[]", 1).as_deref(), Some("Map[][]"));
        assert_eq!(hint_of_type("@Nullable String", 0).as_deref(), Some("String"));
        assert_eq!(hint_of_type("T[]", 0), None);
        assert_eq!(hint_of_type("var", 0), None);
    }

    #[test]
    fn a_name_ending_is_no_subtype() {
        let sigs = ["void f(Widget w)", "void f(Object o)"];
        assert_eq!(pick(&sigs, "NotWidget"), Some(1));
        assert_eq!(pick(&sigs, "SmallWidget"), Some(0));
        // A library class may or may not be a `Widget`.
        assert_eq!(pick(&sigs, "BlueWidget"), None);
    }

    #[test]
    fn array_dimensions_must_agree() {
        let sigs = ["void f(String[] a)", "void f(String[][] a)", "void f(String a)"];
        assert_eq!(pick(&sigs, "String[][]"), Some(1));
        assert_eq!(pick(&sigs, "String[]"), Some(0));
        assert_eq!(pick(&["void f(Object[] a)", "void f(String[] a)"], "String[][]"), Some(0));
        assert_eq!(pick(&["void f(Object[] a)", "void f(long[] a)"], "int[]"), None);
    }

    #[test]
    fn the_most_specific_applicable_overload_wins() {
        let sorted = ["<E extends Comparable<E>> S f(E[] e)", "<Z> S f(Z[] e)", "S f(Iterable<E> e)"];
        assert_eq!(pick(&sorted, "String[]"), Some(0));
        assert_eq!(pick(&["f(Collection c)", "f(Iterable i)", "f(Iterator i)"], "ArrayList"), Some(0));
        assert_eq!(pick(&["f(InputStream a, Writer b)", "f(Reader a, Writer b)"], "StringReader,?"), Some(1));
        // A repo class that shares a JDK name (`Reader`) adds its own supertypes.
        assert_eq!(pick(&["f(InputStream a)", "f(Reader a)", "f(Stream<?> a)"], "StringReader"), Some(1));
        assert_eq!(pick(&["f(Closeable a)", "f(Object a)"], "Path"), None);
        // Neither is more specific than the other.
        assert_eq!(pick(&["f(Widget a, Object b)", "f(Object a, Widget b)"], "Widget,Widget"), None);
    }

    #[test]
    fn an_unknown_argument_proves_nothing_by_itself() {
        let sigs = ["f(String a, InputStream b)", "f(Object a, Reader b)"];
        assert_eq!(pick(&sigs, "String,?"), None);
        assert_eq!(pick(&["f(String a, Reader b)", "f(Object a, Reader b)"], "String,?"), Some(0));
        assert_eq!(pick(&sigs, "?,?"), None);
    }

    #[test]
    fn boxing_and_varargs_come_after_plain_calls() {
        assert_eq!(pick(&["f(Object o)", "f(long n)"], "int"), Some(1));
        assert_eq!(pick(&["f(Integer n)", "f(String s)"], "int"), Some(0));
        assert_eq!(pick(&["f(long n)", "f(String s)"], "Integer"), Some(0));
        assert_eq!(pick(&["f(String... s)", "f(Object o)"], "String"), Some(1));
        assert_eq!(pick(&["f(String... s)", "f(int a, int b)"], "String,String"), Some(0));
    }
}
