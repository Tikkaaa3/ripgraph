//! Go types as a file writes them, reduced to what the calls on their values need.

use crate::model::StrCc;

/// In front of the steps to the type of a value: `Config.Groups.[].Get()`. The start can also be a function, `load()`, or
/// a name of which nothing is known, `?groups`.
pub(crate) const GO_VALUE: &str = "@go:";

/// Behind the name of a type with type arguments: `atomic/Pointer<>`.
pub(crate) const TYPE_ARGS: &str = "<>";

/// Behind all that, for a pointer to a type of another package, `http/Client*`, and for a value that is made: `http.Client{}`.
/// That one is never an interface.
pub(crate) const POINTER: &str = "*";

/// The name alone of a type that `written_type` gives without a list around it.
pub(crate) fn bare(ty: &str) -> &str {
    ty.trim_end_lit(POINTER).trim_end_lit(TYPE_ARGS)
}

/// The type that `raw` names: `caddyhttp/Handler` for `caddyhttp.Handler`. In front stands `[]` for each list, array or
/// map around it and `<-` for each channel. A function is what it gives: `(Server,Client)`. Empty for a type without a name.
pub(crate) fn written_type(raw: &str) -> String {
    let mut around = String::new();
    let mut ty = raw.trim();
    let mut pointer = "";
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
        } else if let Some(element) = ty.strip_prefix("iter.Seq[") {
            // A loop takes its values as those of a channel.
            ("<-", element.strip_suffix(']'))
        } else if let Some(pair) = ty.strip_prefix("iter.Seq2[") {
            ("[]", pair.strip_suffix(']').and_then(|pair| split_list(pair).get(1).copied()))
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
        // `(*Config)`
        if !ty.starts_with('(') {
            pointer = if ty.starts_with('*') { POINTER } else { "" };
        }
        around.push_str(mark);
        ty = inner.trim();
    }
    let (name, args) = ty.split_once('[').map_or((ty, ""), |(name, _)| (name.trim(), TYPE_ARGS));
    let (package, name) = name.split_once('.').map_or((None, name), |(package, name)| (Some(package.trim()), name.trim()));
    let is_name = |name: &str| !name.is_empty() && !name.starts_with(|c: char| c.is_ascii_digit()) && name.chars().all(|c| c.is_alphanumeric() || c == '_');
    match package {
        Some(package) if is_name(package) && is_name(name) => format!("{around}{package}/{name}{args}{pointer}"),
        None if is_name(name) && !is_builtin(name) && !is_word_of_type(name) => format!("{around}{name}{args}"),
        _ => String::new(),
    }
}

/// The type of a value that the code makes, `http.Client{}` or `new(http.Client)`.
pub(crate) fn made_type(raw: &str) -> String {
    let ty = written_type(raw);
    if ty.contains('/') && !ty.ends_with(POINTER) && !ty.starts_with(['[', '<', '(']) { ty + POINTER } else { ty }
}

/// The interfaces of the standard library that a type of the repo can have the methods of.
#[rustfmt::skip]
const STD_INTERFACES: [(&str, &str); 47] = [
    ("ast", "Node Visitor"),
    ("binary", "AppendByteOrder ByteOrder"),
    ("cipher", "AEAD Block BlockMode Stream"),
    ("color", "Color Model"),
    ("context", "Context"),
    ("cookiejar", "PublicSuffixList"),
    ("crypto", "Decapsulator Decrypter Encapsulator MessageSigner Signer SignerOpts"),
    ("draw", "Drawer Image Quantizer RGBA64Image"),
    ("driver", "ColumnConverter Conn ConnBeginTx ConnPrepareContext Connector Driver DriverContext Execer ExecerContext NamedValueChecker Pinger Queryer QueryerContext Result Rows RowsColumnTypeDatabaseTypeName RowsColumnTypeLength RowsColumnTypeNullable RowsColumnTypePrecisionScale RowsColumnTypeScanType RowsNextResultSet SessionResetter Stmt StmtExecContext StmtQueryContext Tx Validator ValueConverter Valuer"),
    ("dwarf", "Type"),
    ("ecdh", "KeyExchanger"),
    ("elliptic", "Curve"),
    ("encoding", "BinaryAppender BinaryMarshaler BinaryUnmarshaler TextAppender TextMarshaler TextUnmarshaler"),
    ("expvar", "Var"),
    ("flag", "Getter Value"),
    ("flate", "Reader Resetter"),
    ("fmt", "Formatter GoStringer ScanState Scanner State Stringer"),
    ("fs", "DirEntry FS File FileInfo GlobFS ReadDirFS ReadDirFile ReadFileFS ReadLinkFS StatFS SubFS"),
    ("gob", "GobDecoder GobEncoder"),
    ("hash", "Cloner Hash Hash32 Hash64 XOF"),
    ("heap", "Interface"),
    ("http", "CloseNotifier CookieJar File FileSystem Flusher Handler Hijacker Pusher ResponseWriter RoundTripper"),
    ("httputil", "BufferPool"),
    ("image", "Image PalettedImage RGBA64Image"),
    ("io", "ByteReader ByteScanner ByteWriter Closer ReadCloser ReadSeekCloser ReadSeeker ReadWriteCloser ReadWriteSeeker ReadWriter Reader ReaderAt ReaderFrom RuneReader RuneScanner Seeker StringWriter WriteCloser WriteSeeker Writer WriterAt WriterTo"),
    ("jpeg", "Reader"),
    ("json", "Marshaler Unmarshaler"),
    ("macho", "Load"),
    ("multipart", "File"),
    ("net", "Addr Conn Error Listener PacketConn"),
    ("os", "DirEntry FileInfo Signal"),
    ("png", "EncoderBufferPool"),
    ("quick", "Generator"),
    ("rand", "Source Source64"),
    ("rpc", "ClientCodec ServerCodec"),
    ("runtime", "Error"),
    ("slog", "Handler Leveler LogValuer"),
    ("smtp", "Auth"),
    ("sort", "Interface"),
    ("sql", "Result Scanner"),
    ("sync", "Locker"),
    ("syscall", "Conn RawConn"),
    ("tar", "FileInfoNames"),
    ("testing", "TB"),
    ("tls", "ClientSessionCache"),
    ("types", "Importer ImporterFrom Sizes Type"),
    ("xml", "Marshaler MarshalerAttr TokenReader Unmarshaler UnmarshalerAttr"),
];

/// Whether `http.Handler` of the standard library is an interface.
pub(crate) fn is_std_interface(package: &str, name: &str) -> bool {
    let of = STD_INTERFACES.binary_search_by(|(of, _)| (*of).cmp(package));
    of.is_ok_and(|at| STD_INTERFACES[at].1.split(' ').any(|interface| interface == name))
}

/// The name that a `struct { .. }` without one gets from its text.
pub(crate) fn anonymous_struct(text: &str) -> String {
    let hash = crate::parser::name_hash(text);
    format!("struct_{:08x}", (hash ^ (hash >> 32)) as u32)
}

/// The types of what the function with this signature gives (`written_type`), with a comma between them: `Server,Client`.
/// The last ones without a name are left out.
pub(crate) fn result_types(sig: &str) -> Option<String> {
    results_behind(from_params(sig)?).filter(|types| !types.is_empty())
}

/// The fewest and the most arguments that the function with this signature takes.
pub(crate) fn takes(sig: &str) -> Option<(u8, u8)> {
    let params = split_list(inside_brackets(from_params(sig)?)?);
    let count = params.iter().filter(|param| !param.trim().is_empty()).count().min(254) as u8;
    Some(if params.iter().any(|param| param.contains("...")) { (count - 1, u8::MAX) } else { (count, count) })
}

/// What a method takes and gives: `(http/ResponseWriter,*http/Request)(error)`, without the names of the parameters. `?` is a
/// type parameter. Empty when the signature is cut.
pub(crate) fn method_shape(sig: &str) -> String {
    let lists = from_params(sig).and_then(|params| Some((inside_brackets(params)?, result_list(params)?)));
    let Some((takes, gives)) = lists else { return String::new() };
    // `func (s *Set[Elem]) Add(elem Elem)`
    let receiver = sig.trim().strip_prefix("func ").and_then(inside_brackets).unwrap_or("");
    let of_receiver = receiver.find('[').and_then(|at| inside_brackets(&receiver[at..])).map(split_list).unwrap_or_default();
    format!("({})({})", type_list(takes, &of_receiver), type_list(gives, &of_receiver))
}

/// A `method_shape` with numbers for its texts, for `same_shape`.
#[derive(Clone, Copy, Default)]
pub(crate) struct Shape {
    /// How many types it takes and gives.
    count: (u8, u8),
    full: u64,
    /// Without the type arguments: `()(Bucket)` for `()(Bucket[float64])`.
    bare: u64,
    /// A type parameter is one of the types, or in the type arguments of one.
    is_open: bool,
    has_open_args: bool,
}

/// `name_of` gives the name that a type has in every file, `?` for a type parameter. `None` when nothing is known.
pub(crate) fn shape_of(shape: &str, name_of: impl Fn(&str) -> String) -> Option<Shape> {
    let (takes, gives) = inside_brackets(shape).zip(after_brackets(shape).and_then(inside_brackets))?;
    let is_name = |c: char| is_word(c) || c == '/';
    let (mut full, mut bare) = (String::new(), String::new());
    // How deep the text is in the brackets of type arguments.
    let mut depth = 0;
    for part in shape.split_inclusive(|c: char| !is_name(c)) {
        let name = part.trim_end_matches(|c| !is_name(c));
        let named = if name.is_empty() { String::new() } else { name_of(name) };
        let sign = &part[name.len()..];
        full.push_str(&named);
        full.push_str(sign);
        let is_args = depth > 0 || sign == "[" && !matches!(name, "" | "map");
        if depth == 0 {
            bare.push_str(&named);
            bare.push_str(if is_args { "" } else { sign });
        }
        if is_args {
            depth += i32::from(sign == "[") - i32::from(sign == "]");
        }
    }
    let hash = |text: &str| crate::parser::name_hash(text);
    let count = (split_list(takes).len().min(255) as u8, split_list(gives).len().min(255) as u8);
    Some(Shape { count, full: hash(&full), bare: hash(&bare), is_open: bare.contains('?'), has_open_args: full.contains('?') })
}

/// Whether two methods take and give the same. A type parameter can stand for any type, so then only their number counts.
/// `Some(false)`: if the type arguments are the same, `Bucket[BC]` and `Bucket[float64]`.
pub(crate) fn same_shape(a: Option<Shape>, b: Option<Shape>) -> Option<bool> {
    let (Some(a), Some(b)) = (a, b) else { return Some(true) };
    if a.count != b.count {
        return None;
    }
    if a.is_open || b.is_open || a.full == b.full {
        return Some(true);
    }
    (a.bare == b.bare && (a.has_open_args || b.has_open_args)).then_some(false)
}

/// `same_shape` by the text alone: `Iterator` can be `chunks.Iterator`, but that is not `chunkenc.Iterator`.
pub(crate) fn may_be_same(a: &str, b: &str) -> bool {
    if [a, b].iter().any(|shape| shape.is_empty() || shape.contains('?')) {
        return same_shape(shape_of(a, str::to_string), shape_of(b, str::to_string)).is_some();
    }
    let parts = |shape| str::split_inclusive(shape, |c: char| !is_word(c) && c != '/').collect::<Vec<_>>();
    let is_same = |(a, b): (&&str, &&str)| match (a.split_once('/'), b.split_once('/')) {
        (Some((_, name)), None) => name == *b,
        (None, Some((_, name))) => name == *a,
        _ => a == b,
    };
    let (a, b) = (parts(a), parts(b));
    a.len() == b.len() && a.iter().zip(&b).all(is_same)
}

/// Result number `at` of `Server,Client`.
pub(crate) fn nth(types: &str, at: usize) -> &str {
    split_list(types).get(at).copied().unwrap_or("")
}

/// `(port int) (*Server, error)`: a signature from its parameters on. A method that an interface declares has no `func`.
fn from_params(sig: &str) -> Option<&str> {
    let mut rest = sig.trim();
    if let Some(func) = rest.strip_prefix("func ") {
        rest = func.trim_start();
        if rest.starts_with('(') {
            rest = after_brackets(rest)?;
        }
    }
    // `Map[K comparable, V any](m map[K]V) []V`
    rest = &rest[rest.find(['(', '['])?..];
    if rest.starts_with('[') {
        rest = after_brackets(rest)?.trim_start();
    }
    Some(rest)
}

/// The types behind the parameters at the start of `(port int) (*Server, error)`.
fn results_behind(params: &str) -> Option<String> {
    let mut types = types_in(result_list(params.trim_start())?, written_type);
    while types.last().is_some_and(String::is_empty) {
        types.pop();
    }
    Some(types.join(","))
}

/// `*Server, error` of `(port int) (*Server, error)`.
fn result_list(params: &str) -> Option<&str> {
    let results = after_brackets(params)?.trim();
    match results.starts_with('(') {
        true => inside_brackets(results),
        false => Some(results.strip_suffix('{').unwrap_or(results).trim()),
    }
}

/// The types in `int, error` or `a, b int, next Handler`.
fn types_in(list: &str, text: impl Fn(&str) -> String) -> Vec<String> {
    let mut parts = split_list(list);
    parts.retain(|part| !part.is_empty());
    // `(server *Server, err error)`, `(a, b *Server)`
    let named = |part: &str| {
        let (name, ty) = part.split_once(char::is_whitespace)?;
        let is_name = name.chars().all(|c| c.is_alphanumeric() || c == '_') && !is_word_of_type(name) && name != "map";
        is_name.then(|| ty.trim().to_string())
    };
    let has_names = parts.iter().any(|part| named(part).is_some());
    let of = |at: usize| if has_names { parts[at..].iter().find_map(|part| named(part)) } else { Some(parts[at].to_string()) };
    (0..parts.len()).map(|at| text(&of(at).unwrap_or_default())).collect()
}

/// `Context,func(int)(error)` for `ctx context.Context, f func(at int) error`.
fn type_list(list: &str, variables: &[&str]) -> String {
    types_in(list, |ty| type_text(ty, variables)).join(",")
}

/// A type without spaces and names of parameters: `*http/Request` for `*http.Request`.
fn type_text(ty: &str, variables: &[&str]) -> String {
    let mut out = String::new();
    let mut rest = ty;
    while let Some(c) = rest.chars().next() {
        let word = &rest[..rest.find(|c| !is_word(c)).unwrap_or(rest.len())];
        rest = &rest[word.len().max(c.len_utf8())..];
        if word.is_empty() {
            out.extend(Some(c).filter(|c| !c.is_whitespace()));
            continue;
        }
        if out.ends_with(is_word) {
            out.push(' ');
        }
        if let Some(name) = rest.strip_prefix('.') {
            out.push_str(&format!("{word}/"));
            rest = name;
            continue;
        }
        if let Some((takes, gives)) = inside_brackets(rest).zip(result_list(rest)).filter(|_| word == "func") {
            return format!("{out}func({})({})", type_list(takes, variables), type_list(gives, variables));
        }
        // `T` and `K2`, but not `testing.T`
        let digits = word.strip_prefix(|c: char| c.is_ascii_uppercase());
        let is_variable = variables.contains(&word) || digits.is_some_and(|rest| rest.chars().all(|c| c.is_ascii_digit()));
        out.push_str(if is_variable && !out.ends_with('/') { "?" } else { word });
    }
    out.replace("interface{}", "any")
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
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
pub(crate) fn is_word_of_type(word: &str) -> bool {
    matches!(word, "chan" | "func" | "interface" | "struct")
}

pub(crate) fn is_builtin(ty: &str) -> bool {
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
            ("[]*labels.Label", "[]labels/Label*"),
            ("*[]labels.Label", "[]labels/Label"),
            ("(*labels.Label)", "labels/Label*"),
            ("*atomic.Pointer[Config]", "atomic/Pointer<>*"),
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
        for (raw, ty) in [("http.Client", "http/Client*"), ("*http.Client", "http/Client*"), ("[]fs.File", "[]fs/File"), ("Config", "Config"), ("func() fs.File", "(fs/File)")] {
            assert_eq!(made_type(raw), ty, "{raw}");
        }
        let text = "struct {\n\tname string\n}";
        assert_eq!(written_type(&format!("[]{text}")), format!("[]{}", anonymous_struct(text)));
    }

    #[test]
    fn interfaces_of_the_standard_library() {
        assert!(STD_INTERFACES.is_sorted());
        assert!(is_std_interface("http", "Handler") && is_std_interface("ast", "Node") && is_std_interface("xml", "TokenReader"));
        assert!(!is_std_interface("http", "Client") && !is_std_interface("sync", "Mutex") && !is_std_interface("zap", "Handler"));
    }

    #[test]
    fn shapes() {
        for (sig, shape) in [
            ("func (a *App) ServeHTTP(w http.ResponseWriter, r *http.Request, next Handler) error {", "(http/ResponseWriter,*http/Request,Handler)(error)"),
            ("ServeHTTP(http.ResponseWriter, *http.Request) error", "(http/ResponseWriter,*http/Request)(error)"),
            ("func (q querier) Get(a, b int, m map[string]func(x int)) (n int, err error)", "(int,int,map[string]func(int)())(int,error)"),
            ("Each(f func(x int) (a string, err error), v ...interface{})", "(func(int)(string,error),...any)()"),
            ("All(\tctx context.Context, ) <-chan *Event", "(context/Context)(<-chan*Event)"),
            ("Close()", "()()"),
            ("func (q *Queue) Push(v T, t *testing.T)", "(?,*testing/T)()"),
            ("func (s *Set[Elem]) Add(e []Elem) chan int", "([]?)(chan int)"),
            ("func (s *Set) Add(e Elem)", "(Elem)()"),
            ("Run(a int, b strin", ""),
        ] {
            assert_eq!(method_shape(sig), shape, "{sig}");
        }
        let name_of = |name: &str| if name == "store/AOptions" { "Options" } else { name }.to_string();
        let same = |a, b| same_shape(shape_of(a, name_of), shape_of(b, name_of)) == Some(true);
        assert!(same("(int)(error)", "(int)(error)") && same("(*store/AOptions)()", "(*Options)()"));
        assert!(!same("(Context)()", "(Options)()") && !same("(int)()", "()(int)") && !same("()(*Entry)", "()(Entry)"));
        // A type parameter can be any type, but it is one.
        assert!(same("(?)()", "(string)()") && !same("(?)()", "()()") && !same("(?)()", "(string)(error)"));
        assert!(same("", "(int)()"), "a cut signature says nothing");
        // `Bucket[BC]` can be `Bucket[float64]`, and two types with other arguments are never the same.
        let args = |a, b| same_shape(shape_of(a, name_of), shape_of(b, name_of));
        assert_eq!(args("()(Bucket[?])", "()(Bucket[float64])"), Some(false));
        assert_eq!(args("()(Bucket[?])", "()(Bucket[?])"), Some(true));
        assert_eq!(args("()(Bucket[map[int]A],?)", "()(Bucket[int],int)"), Some(true));
        for other in ["()(Bucket[int])", "()([]Bucket[?])", "()(Bucket)", "()(Queue[?])", "(int)(Bucket[?])", "()(map[int]Bucket[float64])"] {
            assert_eq!(args("()(Bucket[float64])", other), None, "{other}");
        }
        assert!(may_be_same("(chan<-chunks/Iterator,int)()", "(chan<-Iterator,int)()") && may_be_same("(?)()", "(int)()") && may_be_same("", "()()"));
        assert!(!may_be_same("(chunks/Iterator)()", "(chunkenc/Iterator)()") && !may_be_same("(int)()", "(int,int)()") && !may_be_same("(?)()", "()()"));
    }

    #[test]
    fn counts_of_arguments() {
        for (sig, count) in [
            ("func (s *Store) Swap(i, j int)", Some((2, 2))),
            ("func (s *Store) Wait(in <-chan int, out chan<- string, done func(a, b int) (int, error)) error", Some((3, 3))),
            ("func Join(sep string, parts ...string) string", Some((1, 255))),
            ("func Map[K comparable, V any](m map[K]V, ) []V", Some((1, 1))),
            ("Close() error", Some((0, 0))),
            ("func Cut(a int, b strin", None),
        ] {
            assert_eq!(takes(sig), count, "{sig}");
        }
    }

    #[test]
    fn results() {
        assert_eq!((nth("Server,(A,B),Client", 2), nth("Server", 1), nth(",Client", 1)), ("Client", "", "Client"));
        for (sig, types) in [
            ("func NewServer(cfg *Config) (*Server, error)", Some("Server")),
            ("func (s *Server) Client() *http.Client", Some("http/Client*")),
            ("func Pipe() (*Reader, *Writer)", Some("Reader,Writer")),
            ("func Load() (error, *Config)", Some(",Config")),
            ("func Open(f func(a int) error) (db, old *DB, err error)", Some("DB,DB")),
            ("func Groups() (groups map[string]*Group, err error)", Some("[]Group")),
            ("func Values[K comparable, V any](m map[K]V) []V", Some("[]V")),
            ("func Done() <-chan struct{}", Some("<-struct_")),
            ("func (s *Server) Stop()", None),
            ("func Name() string", None),
            ("func Flush() func(a, b *Server)", Some("()")),
            ("Labels(metric int) labels.Labels", Some("labels/Labels")),
        ] {
            let found = result_types(sig);
            match types {
                Some(start) if start.ends_with("struct_") => assert!(found.is_some_and(|found| found.starts_with(start)), "{sig}"),
                _ => assert_eq!(found.as_deref(), types, "{sig}"),
            }
        }
    }
}
