use ripgraph::model::{EdgeKind, SymbolKind};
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
fn q5_js_commonjs_require_exports_es5_ctor_outline_and_named_fn_expr() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "lib/emitter.js",
        r#"function EventEmitter() {
  this.events = {};
}
module.exports = EventEmitter;
"#,
    );
    write_file(
        &tmp,
        "lib/noop.js",
        r#"module.exports = function noopSet() {
  return 1;
};
"#,
    );
    write_file(
        &tmp,
        "lib/url.js",
        r#"function parseUrl(u) { return u; }
function formatUrl(u) { return u; }
module.exports = { parseUrl, renamed: formatUrl };
"#,
    );
    write_file(
        &tmp,
        "lib/hash.js",
        r#"function computeHash(x) { return x; }
exports.computeHash = computeHash;
module.exports.inlineHelper = function(x) { return x; };
"#,
    );
    write_file(
        &tmp,
        "lib/app.js",
        r#"const EE = require('./emitter');
const noop = require('./noop');
const { parseUrl, renamed: fmt } = require('./url');
const urlMod = require('./url');
const hashFn = require('./hash').computeHash;

const MAX_SOCKETS = 50;
let activeCount = 0;

class Pool {
  maxSize = 10;
  open() {
    const em = new EE();
    noop();
    parseUrl("a");
    fmt("b");
    urlMod.parseUrl("c");
    urlMod.renamed("d");
    hashFn("e");
    return em;
  }
}
"#,
    );

    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let store = GraphStore::open(tmp.path()).unwrap();
    let syms = store.all_symbols().unwrap();
    let edges = store.all_edges().unwrap();

    // Q5.4: `module.exports = function noopSet()` keeps name `noopSet`, NOT `module::exports`
    let noop_set = syms
        .iter()
        .find(|s| s.name == "noopSet" && s.qualified_name == "noopSet")
        .expect("module.exports = function noopSet() must be named `noopSet`");
    assert!(noop_set.exported);
    assert!(
        !syms.iter().any(|s| s.name == "exports" || s.qualified_name == "module::exports"),
        "must not emit bogus `module::exports` symbol"
    );

    // `module.exports.inlineHelper = function() {}` is top-level `inlineHelper`
    assert!(syms.iter().any(|s| s.name == "inlineHelper" && s.qualified_name == "inlineHelper" && s.exported));

    // Q5.3: Top-level non-require vars -> `Variable`, class field -> `Field`, require bindings excluded!
    assert!(syms.iter().any(|s| s.name == "MAX_SOCKETS" && s.kind == SymbolKind::Variable));
    assert!(syms.iter().any(|s| s.name == "activeCount" && s.kind == SymbolKind::Variable));
    assert!(syms.iter().any(|s| s.qualified_name == "Pool::maxSize" && s.kind == SymbolKind::Field));
    assert!(
        !syms.iter().any(|s| matches!(s.name.as_str(), "EE" | "noop" | "urlMod" | "hashFn")),
        "require() variable bindings must NOT be emitted as outline Variable symbols"
    );

    // Q5.1 & Q5.2: Calls inside `Pool::open`
    let open = syms.iter().find(|s| s.qualified_name == "Pool::open").unwrap();
    let emitter = syms.iter().find(|s| s.name == "EventEmitter").unwrap();
    let parse_url = syms.iter().find(|s| s.name == "parseUrl").unwrap();
    let format_url = syms.iter().find(|s| s.name == "formatUrl").unwrap();
    let compute_hash = syms.iter().find(|s| s.name == "computeHash").unwrap();

    let open_calls: Vec<_> = edges
        .iter()
        .filter(|e| e.kind == EdgeKind::Calls && e.src_symbol_id == Some(open.id))
        .collect();

    assert!(
        open_calls.iter().any(|e| e.dst_symbol_id == Some(emitter.id)),
        "new EE() must resolve to ES5 constructor function EventEmitter"
    );
    assert!(
        open_calls.iter().any(|e| e.dst_symbol_id == Some(noop_set.id)),
        "noop() must resolve to module.exports = function noopSet()"
    );
    let parse_count = open_calls.iter().filter(|e| e.dst_symbol_id == Some(parse_url.id)).count();
    assert!(
        parse_count >= 2,
        "both destructured parseUrl() and namespace urlMod.parseUrl() must resolve; got {parse_count}"
    );
    let fmt_count = open_calls.iter().filter(|e| e.dst_symbol_id == Some(format_url.id)).count();
    assert!(
        fmt_count >= 2,
        "both aliased fmt() and namespace urlMod.renamed() must resolve to formatUrl; got {fmt_count}"
    );
    assert!(
        open_calls.iter().any(|e| e.dst_symbol_id == Some(compute_hash.id)),
        "const hashFn = require('./hash').computeHash; hashFn() must resolve to computeHash"
    );
}

#[test]
fn bundled_constructors_do_not_link_to_unrelated_closures() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "bundle.js",
        r#"(function () {
    class n {}
    function buildOne() { return new n(); }
})();
(function () {
    class n {}
    function buildTwo() { return new n(); }
})();
class Unique {}
function buildUnique() { return new Unique(); }
"#,
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let store = GraphStore::open(tmp.path()).unwrap();
    let symbols = store.all_symbols().unwrap();
    let calls: Vec<_> = store.all_edges().unwrap().into_iter()
        .filter(|e| e.kind == EdgeKind::Calls)
        .collect();
    assert_eq!(symbols.iter().filter(|s| s.name == "n").count(), 2);
    let unique = symbols.iter().find(|s| s.name == "Unique").unwrap();
    assert!(calls.iter().any(|e| e.dst_symbol_id == Some(unique.id)));
    for edge in calls {
        let target = symbols.iter().find(|s| Some(s.id) == edge.dst_symbol_id).unwrap();
        if target.name == "n" {
            assert_eq!(Some(target.start_line + 1), edge.line);
        }
    }
}
