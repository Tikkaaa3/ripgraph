//! Q21: which functions are in the index, where they start, and which calls lead to them.

use ripgraph::graph::ImpactOptions;
use ripgraph::packer::OutputFormat;
use ripgraph::reranker::ClassifierBackend;
use ripgraph::store::GraphStore;
use std::fs;
use tempfile::TempDir;

struct Project(TempDir, GraphStore);

fn project(files: &[(&str, &str)]) -> Project {
    let tmp = TempDir::new().unwrap();
    for (path, text) in files {
        let path = tmp.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let store = GraphStore::open(tmp.path()).unwrap();
    Project(tmp, store)
}

impl Project {
    fn path(&self, file: i64) -> String {
        self.1.all_files().unwrap().into_iter().find(|f| f.id == file).unwrap().path
    }

    /// The symbols of a file as `name:line`, in the order of the file.
    fn symbols(&self, file: &str) -> Vec<String> {
        let mut all = self.1.all_symbols().unwrap();
        all.retain(|s| self.path(s.file_id) == file);
        all.sort_by_key(|s| (s.start_line, s.end_line, s.qualified_name.clone()));
        all.iter().map(|s| format!("{}:{}", s.qualified_name, s.start_line)).collect()
    }

    /// What the code in a line of a file leads to, as `file:name:line`.
    fn links(&self, file: &str, line: usize) -> Vec<String> {
        let symbols = self.1.all_symbols().unwrap();
        let edges = self.1.all_edges().unwrap();
        let here = edges.iter().filter(|e| e.line == Some(line) && self.path(e.src_file_id) == file);
        let mut to: Vec<String> = here
            .filter_map(|e| symbols.iter().find(|s| Some(s.id) == e.dst_symbol_id))
            .map(|s| format!("{}:{}:{}", self.path(s.file_id), s.qualified_name, s.start_line))
            .collect();
        to.sort();
        to.dedup();
        to
    }

    /// `links` of the one line with this text, without the lines that they lead to.
    fn links_at(&self, file: &str, text: &str) -> Vec<String> {
        let code = fs::read_to_string(self.0.path().join(file)).unwrap();
        let lines: Vec<usize> = code.lines().enumerate().filter(|(_, line)| line.contains(text)).map(|(at, _)| at + 1).collect();
        assert_eq!(lines.len(), 1, "{text}");
        let links = self.links(file, lines[0]);
        links.iter().map(|link| link.rsplit_once(':').unwrap().0.to_string()).collect()
    }
}

#[test]
fn a_function_set_on_a_js_prototype_is_a_method_of_the_class() {
    let reply = "function Reply (res) {
  this.raw = res
}

Object.defineProperties(Reply.prototype, {
  type: {
    get () {
      return this.header('type')
    }
  },
  accepts: {
    value: function (type) {
      return this.header(type)
    }
  }
})
Object.defineProperty(Reply.prototype, 'size', { value () { return this.accepts('size') } })

Reply.prototype.send = function (payload) {
  this.header('length', payload.length)
  return this
}

Reply.prototype.header = (key, value) => value

Object.assign(Reply.prototype, {
  redirect (url) {
    return this.send(url)
  }
})

function Hooks () {}
Hooks.prototype = {
  add: function (hook) { return this.check(hook) },
  check (hook) { return hook }
}
Hooks.prototype.list = [1, 2]
module.exports = { Reply, Hooks }
";
    let user = "const { Reply, Hooks } = require('./reply')
function answer (res) {
  const reply = new Reply(res)
  reply.send('x')
  reply.redirect('/')
  const hooks = new Hooks()
  hooks.add('end')
}
";
    let p = project(&[("lib/reply.js", reply), ("lib/user.js", user)]);
    assert_eq!(
        p.symbols("lib/reply.js"),
        [
            "Reply:1", "Reply::type::get:7", "Reply::accepts:11", "Reply::size:17", "Reply::send:19", "Reply::header:24",
            "Reply::redirect:27", "Hooks:32", "Hooks::add:34", "Hooks::check:35"
        ]
    );
    for line in [8, 13, 20] {
        assert_eq!(p.links("lib/reply.js", line), ["lib/reply.js:Reply::header:24"], "{line}");
    }
    assert_eq!(p.links("lib/reply.js", 17), ["lib/reply.js:Reply::accepts:11"]);
    assert_eq!(p.links("lib/reply.js", 28), ["lib/reply.js:Reply::send:19"]);
    assert_eq!(p.links("lib/reply.js", 34), ["lib/reply.js:Hooks::check:35"]);
    assert_eq!(p.links("lib/user.js", 4), ["lib/reply.js:Reply::send:19"]);
    assert_eq!(p.links("lib/user.js", 5), ["lib/reply.js:Reply::redirect:27"]);
    assert_eq!(p.links("lib/user.js", 7), ["lib/reply.js:Hooks::add:34"]);
}

#[test]
fn a_js_prototype_in_a_variable_is_that_of_the_class() {
    let text = "(function () {
  var Parser = function Parser (input) { this.input = input }
  Parser.prototype.parse = function () { return this.parseTop() }
  var pp = Parser.prototype
  pp.parseTop = function () { return this.eat(1) }
  Object.assign(pp, { eat (type) { return type } })
  var opts = Parser.defaults
  opts.eat = function () {}
  const parser = new Parser('x')
  parser.parseTop()
})()
";
    let p = project(&[("parser.js", text)]);
    assert_eq!(
        p.symbols("parser.js"),
        ["Parser:2", "Parser::parse:3", "Parser::parseTop:5", "Parser::eat:6", "opts::eat:8"]
    );
    assert_eq!(p.links("parser.js", 3), ["parser.js:Parser::parseTop:5"]);
    assert_eq!(p.links("parser.js", 5), ["parser.js:Parser::eat:6"]);
    assert_eq!(p.links("parser.js", 10), ["parser.js:Parser::parseTop:5"]);
}

#[test]
fn a_method_named_then_is_not_the_one_of_a_promise() {
    let reply = "function Reply () {}
Reply.prototype.then = function (done) { return done }
function wait (stream) {
  const reply = new Reply()
  reply.then(stream)
  stream.read().then(stream)
}
";
    let p = project(&[("lib/reply.js", reply)]);
    assert_eq!(p.links("lib/reply.js", 5), ["lib/reply.js:Reply::then:2"]);
    assert_eq!(p.links("lib/reply.js", 6), [""; 0]);
}

#[test]
fn a_member_with_a_symbol_as_its_name_is_not_the_object_itself() {
    let stores = |word: &str| {
        format!(
            "const kStore = Symbol('store')
class Stores {{
  get (x) {{ return x }}
  fill (x) {{
    this[kStore].get(x)
    this[kStore][0]{word}.get(x)
    this.get(x)
  }}
}}
"
        )
    };
    for (path, text) in [("stores.js", stores("?")), ("stores.ts", stores("!"))] {
        let p = project(&[(path, &text)]);
        assert_eq!(p.links(path, 5), [""; 0], "{path}");
        assert_eq!(p.links(path, 6), [""; 0], "{path}");
        assert_eq!(p.links(path, 7), [format!("{path}:Stores::get:3")]);
    }
}

#[test]
fn js_code_calls_the_function_and_not_its_description() {
    let files = [
        ("lib/reply.js", "class Reply {\n  callNotFound () {}\n}\nmodule.exports = Reply\n"),
        ("types/reply.d.ts", "export interface FastifyReply {\n  callNotFound(): void;\n}\n"),
        ("test/reply.test.js", "function answer (reply) {\n  reply.callNotFound()\n}\n"),
        ("test/reply.test-d.ts", "function answer(reply: any) {\n  reply.callNotFound();\n}\n"),
    ];
    let p = project(&files);
    assert_eq!(p.links("test/reply.test.js", 2), ["lib/reply.js:Reply::callNotFound:2"]);
    assert_eq!(p.links("test/reply.test-d.ts", 2), ["types/reply.d.ts:FastifyReply::callNotFound:2"]);
    // Two of them in JS files: nothing says which.
    let other = ("lib/request.js", "class Request {\n  callNotFound () {}\n}\nmodule.exports = Request\n");
    let p = project(&[files[0], files[1], files[2], other]);
    assert_eq!(p.links("test/reply.test.js", 2), [""; 0]);
}

#[test]
fn a_local_js_function_can_call_itself() {
    let text = "function setup (n) {
  function walk (x) {
    if (x) walk(x - 1)
  }
  const step = (x) => {
    if (x) step(x - 1)
  }
  walk(n)
  step(n)
}
";
    for path in ["setup.js", "setup.ts"] {
        let p = project(&[(path, text)]);
        for (line, to) in [(3, "walk:2"), (6, "step:5"), (8, "walk:2"), (9, "step:5")] {
            assert_eq!(p.links(path, line), [format!("{path}:setup::{to}")], "{line}");
        }
    }
}

#[test]
fn a_local_function_of_a_test_is_a_symbol_of_that_test() {
    let text = "const { test } = require('node:test')
const { waitFor } = require('./helper')
test('one', () => {
  const el = () => 1
  function run () { return el() }
  run()
})
test('two', () => {
  const el = (x) => x
  el(2)
  function Store () {}
  const store = new Store()
  const completion = waitFor()
  completion.stepIn(store)
  outside()
})
function outside () {
  if (one) {
    const load = () => 1
    load()
  } else {
    const load = () => 2
    load()
  }
}
";
    let helper = "function waitFor () {
  function stepIn (x) { return keep(x) }
  const keep = (x) => x
  return { stepIn }
}
module.exports = { waitFor }
";
    // No other file sees a local function.
    let other = "test('three', () => {\n  el(3)\n  keep(3)\n  load()\n})\n";
    let p = project(&[("test/el.test.js", text), ("test/helper.js", helper), ("test/other.test.js", other)]);
    let (one, two) = ("test(\"one\")", "test(\"two\")");
    assert_eq!(
        p.symbols("test/el.test.js"),
        [
            format!("{one}:3"), format!("{one}::el:4"), format!("{one}::run:5"), format!("{two}:8"), format!("{two}::el:9"),
            format!("{two}::Store:11"), "outside:17".into(), "outside::load:19".into(), "outside::load#L22:22".into()
        ]
    );
    let link = |line: usize, to: &str| assert_eq!(p.links("test/el.test.js", line), [to], "{line}");
    link(5, &format!("test/el.test.js:{one}::el:4"));
    link(6, &format!("test/el.test.js:{one}::run:5"));
    link(10, &format!("test/el.test.js:{two}::el:9"));
    link(12, &format!("test/el.test.js:{two}::Store:11"));
    link(13, "test/helper.js:waitFor:1");
    link(14, "test/helper.js:waitFor::stepIn:2");
    link(15, "test/el.test.js:outside:17");
    link(20, "test/el.test.js:outside::load:19");
    link(23, "test/el.test.js:outside::load#L22:22");
    assert_eq!(p.links("test/helper.js", 2), ["test/helper.js:waitFor::keep:3"]);
    for line in [2, 3, 4] {
        assert_eq!(p.links("test/other.test.js", line), [""; 0], "{line}");
    }
}

#[test]
fn a_local_function_is_in_the_test_around_it_when_two_titles_start_alike() {
    // A title is cut after 50 characters. The last two tests have the same title from the start.
    let text = "const { test } = require('node:test')
test('the runner skips all the other functions when one of them fails', () => {
  const next = () => 1
  next()
  on({ close: () => 2 })
})
test('the runner skips all the other functions when one of them fails (with promises)', () => {
  const next = () => 3
  next()
  on({ close: () => 4 })
})
test('same', () => {
  const load = () => 5
  load()
})
test('same', () => {
  function save () {}
  save()
})
";
    let p = project(&[("test/runner.test.js", text)]);
    let db = rusqlite::Connection::open(p.0.path().join(".ripgraph/index.db")).unwrap();
    let mut of_functions = db
        .prepare(
            "SELECT DISTINCT d.start_line, s.start_line FROM edges e JOIN symbols d ON d.id = e.dst_symbol_id
             JOIN symbols s ON s.id = e.src_symbol_id ORDER BY 1, 2",
        )
        .unwrap();
    let of_functions = of_functions.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    let of_functions: Vec<(i64, i64)> = of_functions.map(|r| r.unwrap()).collect();
    // Each function, and the first line of the one test that leads to it.
    assert_eq!(of_functions, [(3, 2), (5, 2), (8, 7), (10, 7), (13, 12), (17, 16)]);
}

#[test]
fn the_tests_of_a_function_are_tests_and_not_their_local_functions() {
    let app = "export function build(x) { return x }\nexport function start() { return build(1) }\n";
    let text = "import { build, start } from '../app'
it('builds', () => {
  const make = () => build(1)
  make()
})
it('starts', () => {
  function run() {
    const again = () => start()
    return again()
  }
  run()
})
";
    let p = project(&[("src/app.ts", app), ("src/__tests__/app.spec.ts", text)]);
    let tests = |of: &str| {
        let part = p.1.load_impact_subgraph(of, 2, ripgraph::model::ImpactDirection::Both).unwrap();
        let mut names: Vec<_> = part.compute_impact(of, 2).unwrap().tests.into_iter().map(|t| t.qualified_name).collect();
        names.sort();
        names
    };
    // The first two of a file that imports the one of the function are in the list too.
    for of in ["build", "start"] {
        assert_eq!(tests(of), ["it(\"builds\")", "it(\"starts\")"], "{of}");
    }
    // `impact --full`
    let options = ImpactOptions { full: true, ..ImpactOptions::new(3) };
    let asked = ["build".to_string()];
    let answer = ripgraph::run_multi_impact_with_options(
        p.0.path(), &asked, None, options, 10, 9000, false, ClassifierBackend::None, OutputFormat::Json, false,
    );
    let answer: serde_json::Value = serde_json::from_str(&answer.unwrap()).unwrap();
    let named = answer["report"]["tests"].as_array().unwrap().iter().map(|t| t["qualified_name"].as_str().unwrap());
    assert_eq!(named.collect::<std::collections::BTreeSet<_>>().len(), 2, "{answer}");
}

#[test]
fn a_function_in_an_object_that_goes_to_a_call_is_a_symbol() {
    let app = "const { save } = require('./store')
function setup (app) {
  app.route({ url: '/', handler: () => save(1) })
  app.route({ url: '/b', handler: function (req) { return save(req) } })
  const opts = { retry: () => save(2) }
  opts.retry()
  on({ close: () => save(3) })
  return { close: () => save(4) }
}
server.route({
  start: (log) => log.write(1)
})
function start () {
  const log = new Log()
  log.write()
}
class Log { write () {} }
module.exports = { setup }
";
    let store = "function save (x) { return x }\nmodule.exports = { save }\n";
    // No name leads to a function in such an object.
    let user = "const { setup } = require('./app')
const made = setup()
made.close()
made.handler()
reply.handler()
handler()
";
    let p = project(&[("src/app.js", app), ("src/store.js", store), ("src/user.js", user)]);
    assert_eq!(
        p.symbols("src/app.js"),
        [
            "setup:2", "setup::handler:3", "setup::handler#L4:4", "setup::opts::retry:5", "setup::close#L7:7", "setup::close:8",
            "start#L11:11", "start:13", "Log:17", "Log::write:17"
        ]
    );
    assert_eq!(p.links("src/app.js", 6), ["src/app.js:setup::opts::retry:5"]);
    assert_eq!(p.links("src/user.js", 3), ["src/app.js:setup::close:8"]);
    for line in [4, 5, 6] {
        assert_eq!(p.links("src/user.js", line), [""; 0], "{line}");
    }
    // The two functions `start` have their own `log`.
    assert_eq!(p.links("src/app.js", 15), ["src/app.js:Log::write:17"]);
    // Who calls `save` are the functions in the objects, and then those who make these objects.
    let part = p.1.load_impact_subgraph("src/store.js:save", 2, ripgraph::model::ImpactDirection::Callers).unwrap();
    let report = part.compute_impact("src/store.js:save", 2).unwrap();
    let names = |callers: &[ripgraph::model::ImpactCaller]| {
        let mut names: Vec<_> = callers.iter().filter_map(|c| Some(c.symbol.as_ref()?.qualified_name.clone())).collect();
        names.sort();
        names.dedup();
        names
    };
    assert_eq!(
        names(&report.hop1_callers),
        ["setup::close", "setup::close#L7", "setup::handler", "setup::handler#L4", "setup::opts::retry"]
    );
    assert_eq!(names(&report.hop2_callers), ["made", "setup"]);
}

#[test]
fn an_overloaded_ts_function_starts_at_its_body() {
    let text = "import { Foo, Bar } from './types';

/** Opens a thing. */
export function open(a: Foo): string;
/** Opens another thing. */
export function open(
  a: Bar,
): string;
export function open(a: any): string {
  return String(a);
}

export class Box {
  size = 1;

  get(a: Foo): string;
  get(a: Bar): string;
  get(a: any): string {
    return open(a);
  }

  put(a: any) {
    return this.get(a);
  }
}
";
    let p = project(&[("src/box.ts", text), ("src/types.ts", "export class Foo {}\nexport class Bar {}\n")]);
    assert_eq!(p.symbols("src/box.ts"), ["open:9", "Box:13", "Box::get:18", "Box::put:22"]);
    assert_eq!(p.links("src/box.ts", 19), ["src/box.ts:open:9"]);
    assert_eq!(p.links("src/box.ts", 23), ["src/box.ts:Box::get:18"]);
    let open = p.1.all_symbols().unwrap().into_iter().find(|s| s.name == "open").unwrap();
    assert_eq!((open.doc.as_str(), open.first_line()), ("Opens a thing.", 4));

    // A line of a header means its function, and the headers are part of what is shown of it.
    let target = |query: &str| {
        let part = p.1.load_impact_subgraph(query, 1, ripgraph::model::ImpactDirection::Callers).unwrap();
        part.compute_impact(query, 1).unwrap().target.qualified_name
    };
    let names: Vec<String> = [4, 5, 7, 10, 14, 16, 17, 20].iter().map(|line| target(&format!("src/box.ts:{line}"))).collect();
    assert_eq!(names, ["open", "open", "open", "open", "Box", "Box::get", "Box::get", "Box::get"]);
    let slice = |spec: &str| ripgraph::run_slice(p.0.path(), &[spec.to_string()], 2000, OutputFormat::Xml, false).unwrap();
    for spec in ["src/box.ts:open", "src/box.ts:5", "open"] {
        let shown = slice(spec);
        assert!(shown.contains("lines=\"4-11\" enclosing=\"open (L9-11)\""), "{spec}: {shown}");
        assert!(shown.contains("4: export function open(a: Foo): string;") && !shown.contains("@overloads"), "{spec}: {shown}");
    }
    assert!(slice("Box::get").contains("lines=\"16-20\" enclosing=\"Box::get (L18-20)\""));
}

#[test]
fn a_go_package_has_the_name_before_its_version() {
    let p = project(&[
        ("go.mod", "module example.com/app/v2\n"),
        ("app.go", "package app\n\ntype App struct{}\n\nfunc (a *App) Stop() {}\n\nfunc Open() *App { return &App{} }\n"),
        ("api/v2/api.go", "package api\n\nfunc Serve() {}\n"),
        ("codec/codec.go", "package codec\n\nfunc Marshal(v any) []byte { return nil }\n"),
        (
            "cmd/main.go",
            "package main

import (
\t\"example.com/app/v2\"
\t\"example.com/app/v2/api/v2\"
\t\"example.com/app/v2/codec\"
\t\"github.com/other/go-words/v3\"
\t\"gopkg.in/yaml.v3\"
)

type App struct{}

func (a *App) Stop() {}

func run(a *app.App, own *App) {
\ta.Stop()
\town.Stop()
\tapi.Serve()
\tcodec.Marshal(a)
\tyaml.Marshal(a)
\twords.Marshal(a)
\tapp.Open().Stop()
}
",
        ),
    ]);
    assert_eq!(p.links("cmd/main.go", 16), ["app.go:App::Stop:5"]);
    assert_eq!(p.links("cmd/main.go", 17), ["cmd/main.go:App::Stop:13"]);
    assert_eq!(p.links("cmd/main.go", 18), ["api/v2/api.go:Serve:3"]);
    assert_eq!(p.links("cmd/main.go", 19), ["codec/codec.go:Marshal:3"]);
    assert_eq!(p.links("cmd/main.go", 20), [""; 0]);
    assert_eq!(p.links("cmd/main.go", 21), [""; 0]);
    assert_eq!(p.links("cmd/main.go", 22), ["app.go:App::Stop:5", "app.go:Open:7"]);
}

const GO_WEB: &str = "package web

type Handler struct{}

func (h *Handler) ServeHTTP() {}

func (h *Handler) Close() {}

type Pool struct{ first *Handler }

func NewPool() (*Pool, *Handler, error) { return nil, nil, nil }

func (p *Pool) Get() *Handler { return p.first }

var Default = &Handler{}

type Routes []*Handler

type Events chan *Handler

type Maker func() (*Handler, error)
";

#[test]
fn a_go_type_is_the_one_of_its_package() {
    let app = "package app

import (
\t\"net/http\"
\t\"sync/atomic\"

\t\"example.com/app/web\"
)

type Handler struct{}

func (h *Handler) ServeHTTP() {}

func (h *Handler) Close() {}

type Pool struct{}

func (p *Pool) Get() *Handler { return nil }

func NewPool() *Pool { return nil }

type T struct{}

func (t T) Close() {}

type Page = web.Handler

type server struct {
\t*web.Pool
\tinner   http.Handler
\thandler *web.Handler
\town     *Handler
\troutes  web.Routes
\tbyName  map[string][]*web.Handler
\tevents  web.Events
\tmaker   web.Maker
\topen    func() (*web.Pool, error)
\tt       T
\tpage    Page
\tcurrent atomic.Pointer[Handler]
}

func (s *server) fields() {
\ts.inner.ServeHTTP()
\ts.handler.ServeHTTP()
\ts.own.ServeHTTP()
\ts.routes[0].Close()
\ts.byName[\"a\"][1].Close()
\ts.t.Close()
\ts.page.Close()
}

func (s *server) steps(given any) {
\tfor _, list := range s.byName {
\t\tlist[0].Close()
\t}
\tfor event := range s.events {
\t\tevent.Close()
\t}
\tselect {
\tcase received := <-s.events:
\t\treceived.Close()
\t}
\tmade, _ := s.maker()
\tmade.Close()
\tpool, _ := s.open()
\tpool.Get().Close()
\ts.Get().Close() // of the type in it
\ts.Pool.Get()
\tweb.Default.Close()
\t_, second, _ := web.NewPool()
\tsecond.Close()
\tNewPool().Get().Close() // the own one
\tgiven.(*web.Handler).Close()
\t(&web.Handler{}).ServeHTTP()
\tclosure := func() *web.Pool { return nil }
\tclosure().Get()
}

func request(r *http.Request, s *server) {
\tr.Close()
\tr.Body.Close()
\ts.current.Load().ServeHTTP()
}
";
    let p = project(&[("go.mod", "module example.com/app\n"), ("web/web.go", GO_WEB), ("app/app.go", app)]);
    let (web, own) = ("web/web.go:Handler::Close", "app/app.go:Handler::Close");
    let at = |text: &str| p.links_at("app/app.go", text);
    assert_eq!(at("s.inner.ServeHTTP()"), [""; 0], "of net/http");
    assert_eq!(at("s.handler.ServeHTTP()"), ["web/web.go:Handler::ServeHTTP"]);
    assert_eq!(at("s.own.ServeHTTP()"), ["app/app.go:Handler::ServeHTTP"]);
    for text in ["s.routes[0].", "s.byName[\"a\"][1].", "s.page.Close", "list[0].", "event.Close", "received.Close", "made.Close", "web.Default.", "second.Close"] {
        assert_eq!(at(text), [web], "{text}");
    }
    assert_eq!(at("s.t.Close()"), ["app/app.go:T::Close"]);
    assert_eq!(at("pool.Get().Close()"), [web, "web/web.go:Pool::Get"]);
    assert_eq!(at("s.Get().Close()"), [web, "web/web.go:Pool::Get"]);
    assert_eq!(at("s.Pool.Get()"), ["web/web.go:Pool::Get"]);
    assert_eq!(at("NewPool().Get().Close()"), [own, "app/app.go:NewPool", "app/app.go:Pool::Get"]);
    assert_eq!(at("given.(*web.Handler)"), ["web/web.go:Handler", web]);
    assert_eq!(at("(&web.Handler{}).ServeHTTP()"), ["web/web.go:Handler", "web/web.go:Handler::ServeHTTP"]);
    assert_eq!(at("closure().Get()"), ["web/web.go:Pool::Get"]);
    assert_eq!(at("r.Close()"), [""; 0]);
    assert_eq!(at("r.Body.Close()"), [""; 0]);
}

#[test]
fn a_go_name_is_a_local_or_one_of_the_package() {
    let level = "package app

type Level int

func (l Level) String() string { return \"\" }

func (l Level) next() Level { return l }

const (
\tLow Level = iota
\tHigh
)

func contains(list []string, x string) bool { return false }

func load() Level { return Low }
";
    let app = "package app

import (
\t\"net/url\"

\t\"example.com/app/web\"
)

type Page struct{}

func (p *Page) Open() {}

func (p *Page) ServeHTTP() {}

func (p *Page) Error() string { return \"\" }

func names(web *Page, load func() *Page) {
\tweb.ServeHTTP()
\tload() // the parameter
\tload().Open()
}

func calls(xs []string) {
\tcontains(xs, \"a\")
\tnext() // no method
\tload().next()
\tHigh.String()
\tLevel.String(Low)
\tLevel(2).next()
}

func hidden(list []string) {
\turl, err := list[0]
\turl.Open()
\terr.Error()
}

func packages() {
\turl.Parse(\"/\")
\tweb.NewPool()
\tload := load()
\tload.String()
}
";
    let test = "package app_test

import (
\t\"testing\"

\t. \"example.com/app/web\"
)

func load() *Handler { return nil }

func TestLoad(t *testing.T) {
\tload().ServeHTTP()
\tNewPool()
\tcontains(nil, \"\")
}
";
    let p = project(&[
        ("go.mod", "module example.com/app\n"),
        ("web/web.go", GO_WEB),
        ("app/level.go", level),
        ("app/app.go", app),
        ("app/app_test.go", test),
    ]);
    let at = |text: &str| p.links_at("app/app.go", text);
    assert_eq!(at("web.ServeHTTP()"), ["app/app.go:Page::ServeHTTP"], "a parameter hides the package");
    assert_eq!(at("load() // the parameter"), [""; 0]);
    assert_eq!(at("load().Open()"), ["app/app.go:Page::Open"]);
    assert_eq!(at("contains(xs"), ["app/level.go:contains"]);
    assert_eq!(at("next() // no method"), [""; 0]);
    assert_eq!(at("load().next()"), ["app/level.go:Level::next", "app/level.go:load"]);
    assert_eq!(at("High.String()"), ["app/level.go:Level::String"]);
    assert_eq!(at("Level.String(Low)"), ["app/level.go:Level::String"]);
    assert_eq!(at("Level(2).next()"), ["app/level.go:Level", "app/level.go:Level::next"]);
    assert_eq!(at("err.Error()"), [""; 0]);
    assert_eq!(at("url.Parse"), [""; 0]);
    assert_eq!(at("web.NewPool()"), ["web/web.go:NewPool"]);
    assert_eq!(at("load := load()"), ["app/level.go:load"]);
    assert_eq!(at("load.String()"), ["app/level.go:Level::String"]);
    let at = |text: &str| p.links_at("app/app_test.go", text);
    assert_eq!(at("load().ServeHTTP()"), ["app/app_test.go:load", "web/web.go:Handler::ServeHTTP"]);
    assert_eq!(at("NewPool()"), ["web/web.go:NewPool"], "taken in by the import");
    assert_eq!(at("contains(nil"), [""; 0], "the test is another package");
}

const GO_STORE: &str = "package store

import \"io\"

type Entry struct{}

func (e *Entry) Size() int { return 0 }

type Key = string

type Store interface {
\tGet(key string) (*Entry, error)
\tFirst() *Entry
}

type Wide interface {
\tStore
\tWalk(each func(name string) bool)
}

type Closing interface {
\tio.Closer
\tFirst() *Entry
}

type Closer interface {
\tClose() error
}

type Disk struct{}

func (d *Disk) Get(k Key) (*Entry, error) { return nil, nil }

func (d *Disk) First() *Entry { return nil }

func (d *Disk) Walk(each func(string) bool) {}

// Half has one of the two.
type Half struct{}

func (h Half) Get(key string) (e *Entry, err error) { return }

// Whole has the other one.
type Whole struct {
\tHalf
}

func (w *Whole) First() *Entry { return nil }

// Numbered takes something else.
type Numbered struct{}

func (n *Numbered) Get(key int) (*Entry, error) { return nil, nil }

func (n *Numbered) First() *Entry { return nil }

func (n *Numbered) Close() error { return nil }
";

#[test]
fn a_call_on_a_go_interface_reaches_the_types_that_have_all_its_methods() {
    let other = "package other

import \"example.com/app/store\"

type Entry struct{}

// Remote gives the entry of the store.
type Remote struct{}

func (r Remote) Get(key string) (*store.Entry, error) { return nil, nil }

func (r Remote) First() *store.Entry { return nil }

// Foreign gives its own.
type Foreign struct{}

func (f Foreign) Get(key string) (*Entry, error) { return nil, nil }

func (f Foreign) First() *Entry { return nil }

func (f Foreign) secret() {}
";
    let app = "package app

import \"example.com/app/store\"

type guarded interface {
\tsecret()
}

type own struct{}

func (o own) secret() {}

type server struct {
\tstore.Store
\tclosing store.Closing
}

func (s *server) run(any store.Store, wide store.Wide, closer store.Closer, hidden guarded, value interface{}) {
\tany.Get(\"a\")
\tany.First().Size()
\twide.Get(\"b\")
\twide.Walk(nil)
\ts.Get(\"c\")
\ts.closing.Close()
\ts.closing.First()
\tcloser.Close()
\thidden.secret()
\tvalue.(interface{ Get(key string) int }).Get(\"d\")
}
";
    let test = "package app

import \"example.com/app/store\"

type fake struct {
\tstore.Half
}

func (f fake) First() *store.Entry { return nil }

func check(any store.Store) {
\tany.First() // in a test
}
";
    let p = project(&[
        ("go.mod", "module example.com/app\n"),
        ("app/app.go", app),
        ("app/app_test.go", test),
        ("other/other.go", other),
        ("store/store.go", GO_STORE),
    ]);
    let at = |text: &str| p.links_at("app/app.go", text);
    let get = ["other/other.go:Remote::Get", "store/store.go:Disk::Get", "store/store.go:Half::Get", "store/store.go:Store::Get"];
    assert_eq!(at("any.Get"), get);
    let first = ["other/other.go:Remote::First", "store/store.go:Disk::First", "store/store.go:Entry::Size", "store/store.go:Store::First", "store/store.go:Whole::First"];
    assert_eq!(at("any.First().Size()"), first);
    assert_eq!(at("wide.Get"), ["store/store.go:Disk::Get", "store/store.go:Store::Get"], "the others have no `Walk`");
    assert_eq!(at("wide.Walk"), ["store/store.go:Disk::Walk", "store/store.go:Wide::Walk"]);
    assert_eq!(at("s.Get"), get, "the interface in the struct");
    assert_eq!(at("s.closing.Close()"), [""; 0], "of a library, and not the own `Closer`");
    assert!(at("s.closing.First()").contains(&"store/store.go:Closing::First".to_string()));
    assert_eq!(at("closer.Close()"), ["store/store.go:Closer::Close", "store/store.go:Numbered::Close"]);
    assert_eq!(at("hidden.secret()"), ["app/app.go:guarded::secret", "app/app.go:own::secret"], "a name with a small letter stays in its package");
    assert_eq!(at("value.(interface"), [""; 0], "an interface without a name has no symbols");
    let in_test = p.links_at("app/app_test.go", "any.First() // in a test");
    assert!(in_test.contains(&"app/app_test.go:fake::First".to_string()), "{in_test:?}");
}

/// `//go:build` and the name of a file say for which build it is. A call never reaches a file that is not in its build.
#[test]
fn a_go_call_stays_in_the_build_of_its_file() {
    let list = |tag: &str, test: &str| format!("//go:build {tag}\n\npackage list\n\ntype Bag struct{{}}\n\nfunc New() *Bag {{ return nil }}\n\nfunc (l *Bag) Len() int {{ return 0 }}\n\nfunc {test}() {{\n\tnewest := New()\n\tnewest.Len()\n}}\n");
    let project = project(&[
        ("go.mod", "module example.com/m\n\ngo 1.22\n"),
        ("list/fast.go", &list("fast", "useFast")),
        ("list/small.go", &list("small", "useSmall")),
        ("list/plain.go", &list("!fast && !small", "usePlain")),
        ("list/all.go", "package list\n\nfunc Count() int { return New().Len() }\n"),
        ("list/all_test.go", "//go:build !fast\n\npackage list\n\nfunc check() {\n\tNew()\n\tlock()\n}\n"),
        ("list/lock_windows.go", "package list\n\nfunc lock() {}\n"),
        ("list/lock_unix.go", "//go:build !windows\n\npackage list\n\nfunc lock() {}\n"),
        ("list/call_windows.go", "package list\n\nfunc onWindows() { lock() }\n"),
        ("list/call_linux_test.go", "package list\n\nfunc onLinux() { lock() }\n"),
        ("use/fast.go", "//go:build fast\n\npackage use\n\nimport \"example.com/m/list\"\n\nfunc use(l list.Bag) {\n\tlist.New()\n\tl.Len()\n}\n"),
    ]);
    for name in ["fast", "small", "plain"] {
        let file = format!("list/{name}.go");
        assert_eq!(project.links_at(&file, "newest := "), [format!("{file}:New")]);
        assert_eq!(project.links_at(&file, "newest.Len"), [format!("{file}:Bag::Len")]);
    }
    let all = |name: &str| ["fast", "plain", "small"].map(|file| format!("list/{file}.go:{name}")).to_vec();
    assert_eq!(project.links_at("list/all.go", "New()"), [all("Bag::Len"), all("New")].concat().into_iter().collect::<std::collections::BTreeSet<_>>().into_iter().collect::<Vec<_>>());
    assert_eq!(project.links_at("list/all_test.go", "New()"), ["list/plain.go:New", "list/small.go:New"]);
    assert_eq!(project.links_at("list/all_test.go", "lock()"), ["list/lock_unix.go:lock", "list/lock_windows.go:lock"]);
    assert_eq!(project.links_at("list/call_windows.go", "lock()"), ["list/lock_windows.go:lock"]);
    assert_eq!(project.links_at("list/call_linux_test.go", "lock()"), ["list/lock_unix.go:lock"]);
    assert_eq!(project.links_at("use/fast.go", "list.New()"), ["list/fast.go:New"]);
    assert_eq!(project.links_at("use/fast.go", "l.Len()"), ["list/fast.go:Bag::Len"]);
    assert_eq!(project.links_at("use/fast.go", "func use"), ["list/fast.go:Bag"]);
}

/// Go: another name of a type, also of one with type parameters, has its methods, and a variable can hold a function.
#[test]
fn a_go_alias_and_a_function_in_a_variable_are_followed() {
    let main = "package main\n\nimport (\n\t\"example.com/m/bag\"\n\t\"example.com/m/pub\"\n)\n\ntype Other struct{}\n\nfunc (o *Other) Put(x string) {}\n\nfunc open() *bag.Box { return nil }\n\nvar opener = open\n\nvar maker = bag.Make[string]\n\nfunc use(a *pub.Sack[string], b *pub.Box, c pub.Copy[string], d *bag.Box) {\n\ta.Put(\"a\")\n\tb.Name()\n\tc.Put(\"c\")\n\td.Name()\n\topener().Name()\n\tmaker().Put(\"m\")\n\tpub.New().Name()\n}\n";
    let project = project(&[
        ("go.mod", "module example.com/m\n\ngo 1.24\n"),
        ("bag/bag.go", "package bag\n\ntype Bag[T comparable] struct{}\n\nfunc (b *Bag[T]) Put(x T) {}\n\nfunc Make[T comparable]() *Bag[T] { return nil }\n\ntype Box struct{}\n\ntype Crate = Box\n\nfunc (c *Crate) Name() string { return \"\" }\n\nfunc New() *Box { return nil }\n"),
        ("pub/pub.go", "package pub\n\nimport \"example.com/m/bag\"\n\ntype Sack[T comparable] = bag.Bag[T]\n\ntype Copy[T comparable] bag.Bag[T]\n\ntype Box = bag.Box\n\nvar New = bag.New\n\nfunc in(s *Sack[string]) {\n\ts.Put(\"in\")\n}\n"),
        ("main.go", main),
    ]);
    let put = ["bag/bag.go:Bag::Put"];
    assert_eq!(project.links_at("main.go", "a.Put"), put);
    assert_eq!(project.links_at("pub/pub.go", "s.Put"), put);
    assert_eq!(project.links_at("main.go", "maker().Put"), ["bag/bag.go:Bag::Put", "main.go:maker"]);
    let name = "bag/bag.go:Crate::Name";
    for (call, links) in [("b.Name", vec![name]), ("d.Name", vec![name]), ("opener().Name", vec![name, "main.go:opener"]), ("New().Name", vec![name, "pub/pub.go:New"])] {
        assert_eq!(project.links_at("main.go", call), links, "{call}");
    }
    assert!(project.links_at("main.go", "c.Put").is_empty(), "a new type has no methods of the other");
}

/// Go: what stands in `Bucket[..]` decides whether a type has the methods of an interface with a type parameter, and no
/// type is known there. So the call stays open. The two test packages of a folder are one program, and a type in a test can
/// bring a method that is none of it.
#[test]
fn a_go_interface_reaches_types_with_type_arguments_and_those_of_tests() {
    let iter = "package iter\n\ntype Bucket[N any] struct{}\n\ntype Iterator[BC any] interface {\n\tNext() bool\n\tAt() Bucket[BC]\n}\n\ntype floats struct{}\n\nfunc (f *floats) Next() bool { return false }\n\nfunc (f *floats) At() Bucket[float64] { return Bucket[float64]{} }\n\ntype words struct{}\n\nfunc (w *words) Next() bool { return false }\n\nfunc (w *words) At() string { return \"\" }\n\ntype all[BC any] struct{}\n\nfunc (a *all[BC]) Next() bool { return false }\n\nfunc (a *all[BC]) At() Bucket[BC] { return Bucket[BC]{} }\n\nfunc walk(it Iterator[float64]) {\n\tit.Next()\n}\n";
    let project_of = |files: &[(&str, &str)]| project(&[&[("go.mod", "module example.com/m\n")], files].concat());
    let p = project_of(&[("iter/iter.go", iter)]);
    assert_eq!(p.links_at("iter/iter.go", "it.Next()"), ["iter/iter.go:Iterator::Next", "iter/iter.go:all::Next"]);
    let result = p.1.raw_calls().unwrap().into_iter().find(|call| call.callee == "Next").unwrap().result;
    assert_eq!(result, ripgraph::call_result::CallResult::Capped);

    let store = "package store\n\ntype Opener interface {\n\tOpen() error\n\tStats() int\n}\n\nfunc Use(o Opener) {\n\to.Open()\n}\n";
    let db = "package db\n\ntype DB struct{}\n\nfunc (d *DB) Open() error { return nil }\n";
    let wrapped = "package store\n\nimport \"example.com/m/db\"\n\ntype testDB struct {\n\t*db.DB\n}\n\nfunc (t testDB) Stats() int { return 0 }\n\ntype fake struct{}\n\nfunc (f fake) Open() error { return nil }\n\nfunc (f fake) Stats() int { return 0 }\n";
    let near = "package store_test\n\nimport \"example.com/m/store\"\n\nfunc check(o store.Opener) {\n\to.Stats()\n}\n";
    let p = project_of(&[("store/store.go", store), ("db/db.go", db), ("store/in_test.go", wrapped), ("store/out_test.go", near), ("use/use_test.go", &near.replace("store_test", "use"))]);
    assert_eq!(p.links_at("store/store.go", "o.Open()"), ["db/db.go:DB::Open", "store/store.go:Opener::Open"]);
    assert_eq!(p.links_at("store/out_test.go", "o.Stats()"), ["store/in_test.go:fake::Stats", "store/in_test.go:testDB::Stats", "store/store.go:Opener::Stats"]);
    assert_eq!(p.links_at("use/use_test.go", "o.Stats()"), ["store/store.go:Opener::Stats"]);
}

/// Go: a test is a program with what its folder imports, and so is a `package main`. A call and a type that no program has
/// both never meet.
#[test]
fn a_go_call_reaches_the_types_of_its_programs() {
    let of = |package: &str, more: &str| {
        let imports: String = more.split(' ').filter(|name| !name.is_empty()).map(|name| format!("import _ \"example.com/m/{name}\"\n")).collect();
        format!("package {package}\n\nimport \"example.com/m/store\"\n{imports}")
    };
    let ty = |name: &str| format!("\ntype {name} struct{{}}\n\nfunc ({name}) Open() error {{ return nil }}\n");
    let call = "\nfunc use(o store.Opener) {\n\to.Open()\n}\n";
    let p = project(&[
        ("go.mod", "module example.com/m\n"),
        ("store/store.go", "package store\n\ntype Opener interface {\n\tOpen() error\n}\n\nfunc Use(o Opener) {\n\to.Open()\n}\n"),
        ("db/db.go", &format!("package db\n{}", ty("DB"))),
        ("mock/mock.go", &format!("package mock\n{}", ty("Mock"))),
        ("cmd/main.go", &(of("main", "db") + &ty("local") + call)),
        ("cmd/main_test.go", &of("main", "mock")),
        ("tool/tool.go", &(of("main", "db") + call)),
        ("other/other.go", &(of("other", "") + call)),
        ("other/other_test.go", &(of("other", "db") + &call.replace("use", "check"))),
    ]);
    let (store, db, mock, local) = ("store/store.go:Opener::Open", "db/db.go:DB::Open", "mock/mock.go:Mock::Open", "cmd/main.go:local::Open");
    for (file, expected) in [
        ("store/store.go", vec![local, db, mock, store]),
        ("other/other.go", vec![db, mock, store]),
        ("cmd/main.go", vec![local, db, mock, store]),
        ("tool/tool.go", vec![db, store]),
        ("other/other_test.go", vec![db, store]),
    ] {
        assert_eq!(p.links_at(file, "o.Open()"), expected, "{file}");
    }
}

/// Go: a method that is called through its type has the value as its first argument.
#[test]
fn a_go_method_is_called_through_its_type() {
    let p = project(&[
        ("go.mod", "module example.com/m\n"),
        ("shelf/shelf.go", "package shelf\n\ntype base struct{}\n\nfunc (b *base) Close() {}\n\ntype Shelf struct {\n\t*base\n\tn int\n}\n\nfunc (s *Shelf) Put(key, value string) { s.n++ }\n\nfunc (s Shelf) Len() int { return s.n }\n\n\
             func Fill(s *Shelf) {\n\t(*Shelf).Put(s, \"a\", \"b\")\n\tShelf.Len(*s)\n\t(*Shelf).Close(s)\n}\n"),
        ("use/use.go", "package use\n\nimport \"example.com/m/shelf\"\n\nfunc Fill(s *shelf.Shelf) {\n\t(*shelf.Shelf).Put(s, \"c\", \"d\")\n\tshelf.Shelf.Len(*s)\n}\n"),
    ]);
    for (file, call, method) in [
        ("shelf/shelf.go", "(*Shelf).Put(s", "Shelf::Put"),
        ("shelf/shelf.go", "Shelf.Len(*s)", "Shelf::Len"),
        ("shelf/shelf.go", "(*Shelf).Close(s)", "base::Close"),
        ("use/use.go", "(*shelf.Shelf).Put(s", "Shelf::Put"),
        ("use/use.go", "shelf.Shelf.Len(*s)", "Shelf::Len"),
    ] {
        let links = p.links_at(file, call);
        assert!(links.contains(&format!("shelf/shelf.go:{method}")), "{file} {call}: {links:?}");
    }
}

/// Go: an import means a folder by the `module` line of the `go.mod` above that folder, also in a project with several. A
/// package of a library stays one, also when a folder of the project has the same name.
#[test]
fn a_go_import_means_the_module_with_its_path() {
    let p = project(&[
        ("go.mod", "module corp.io/app\n\nreplace (\n\tcorp.io/fork v1.0.0 => ./forks/old // for now\n)\n"),
        ("kit/go.mod", "module corp.io/kit/v2\n"),
        ("kit/wait/wait.go", "package wait\n\ntype List struct{ n int }\n\nfunc (l *List) Stop(id int) { l.n = id }\n"),
        ("libs/tool/go.mod", "module \"corp.io/tool\"\n"),
        ("libs/tool/tool.go", "package tool\n\ntype Saver interface{ Save(s string) }\n\nfunc Run(s Saver) {\n\ts.Save(\"x\")\n}\n"),
        ("forks/old/go.mod", "module corp.io/other\n"),
        ("forks/old/trim/trim.go", "package trim\n\nfunc Trim() {}\n"),
        ("web/web.go", "package web\n\nfunc Show() {}\n"),
        (
            "srv/srv.go",
            "package srv\n\nimport (\n\t\"corp.io/app/web\"\n\t\"corp.io/fork/trim\"\n\t\"corp.io/kit/v2/wait\"\n)\n\ntype Server struct{ list *wait.List }\n\n\
             func (s *Server) Halt() {\n\ts.list.Stop(2)\n\ttrim.Trim()\n\tweb.Show()\n}\n",
        ),
        ("srv/view.go", "package srv\n\nimport \"example.org/lib/web\"\n\nfunc view() {\n\tweb.Show()\n}\n"),
        ("main.go", "package main\n\nimport \"corp.io/tool\"\n\ntype Disk struct{}\n\nfunc (d *Disk) Save(s string) {}\n\nfunc main() {\n\ttool.Run(&Disk{})\n}\n"),
        ("examples/a/go.mod", "module example.com/demo\n"),
        ("examples/a/lib/lib.go", "package lib\n\nfunc Go() {}\n"),
        ("examples/b/go.mod", "module example.com/demo\n"),
        ("examples/b/lib/lib.go", "package lib\n\nfunc Go() {}\n"),
        ("examples/b/main.go", "package main\n\nimport \"example.com/demo/lib\"\n\nfunc main() {\n\tlib.Go()\n}\n"),
    ]);
    for (file, call, expected) in [
        ("srv/srv.go", "s.list.Stop(2)", vec!["kit/wait/wait.go:List::Stop"]),
        ("srv/srv.go", "trim.Trim()", vec!["forks/old/trim/trim.go:Trim"]),
        ("srv/srv.go", "web.Show()", vec!["web/web.go:Show"]),
        ("srv/view.go", "web.Show()", vec![]),
        ("main.go", "tool.Run(", vec!["libs/tool/tool.go:Run", "main.go:Disk"]),
        ("libs/tool/tool.go", "s.Save(", vec!["libs/tool/tool.go:Saver::Save", "main.go:Disk::Save"]),
        ("examples/b/main.go", "lib.Go()", vec!["examples/b/lib/lib.go:Go"]),
    ] {
        assert_eq!(p.links_at(file, call), expected, "{file} {call}");
    }
    // Without any `go.mod` the ending of the path has to do.
    let p = project(&[
        ("web/web.go", "package web\n\nfunc Show() {}\n"),
        ("srv/srv.go", "package srv\n\nimport \"corp.io/app/web\"\n\nfunc view() {\n\tweb.Show()\n}\n"),
    ]);
    assert_eq!(p.links_at("srv/srv.go", "web.Show()"), ["web/web.go:Show"]);
}

#[test]
fn a_go_interface_method_is_a_symbol_and_never_dead() {
    let many: String = (0..11).map(|at| format!("\ntype T{at} struct{{}}\n\nfunc (t T{at}) Run() {{}}\n")).collect();
    let app = format!("package app\n\ntype Runner interface {{\n\t// Run starts it.\n\tRun()\n\tunused()\n}}\n\ntype Any interface {{\n\tRun()\n}}\n\nfunc start(r Any) {{\n\tr.Run()\n}}\n{many}\nfunc (t T0) Stop() {{}}\n");
    let p = project(&[("go.mod", "module example.com/app\n"), ("app.go", &app)]);
    assert_eq!(p.symbols("app.go")[..5], ["Runner:3", "Runner::Run:5", "Runner::unused:6", "Any:9", "Any::Run:10"]);
    assert_eq!(p.links("app.go", 14), ["app.go:Any::Run:10"], "too many types to name them");
    let result = p.1.raw_calls().unwrap().into_iter().find(|call| call.callee == "Run").unwrap().result;
    assert_eq!(result, ripgraph::call_result::CallResult::Capped);
    let (dead, ..) = p.1.compute_dead_code_sql(None, true, None).unwrap();
    let dead = dead.unused.iter().chain(&dead.exported_unused).map(|e| &e.symbol);
    let dead: Vec<&str> = dead.filter(|s| s.kind == ripgraph::model::SymbolKind::Method).map(|s| s.qualified_name.as_str()).collect();
    assert_eq!(dead, ["T0::Stop"]);
}

const RUST_STORE: &str = "\
pub trait Store {
    fn save(&self);
    fn load(&self) -> u32 {
        1
    }
    fn opened(self) -> Self
    where
        Self: Sized;
}

pub struct Disk;

impl Disk {
    pub fn size(&self) -> u32 {
        2
    }
}

impl Store for Disk {
    fn save(&self) {}
    fn opened(self) -> Self {
        self
    }
}

pub struct Pen;

impl Pen {
    pub fn save(&self) {}
}

extern \"C\" {
    fn strlen(text: *const u8) -> usize;
}
";

#[test]
fn a_rust_trait_method_without_a_body_is_a_symbol_and_never_dead() {
    let many: String = (0..11).map(|at| format!("\npub struct T{at};\n\nimpl Stage for T{at} {{\n    fn run(&self) {{}}\n}}\n")).collect();
    let app = format!("pub trait Stage {{\n    fn run(&self);\n    fn unused(&self);\n}}\n\nfn start(stage: &dyn Stage) {{\n    stage.run();\n}}\n{many}\nimpl T0 {{\n    fn stop(&self) {{}}\n}}\n");
    let p = project(&[("Cargo.toml", "[package]\nname = \"app\"\n"), ("src/store.rs", RUST_STORE), ("src/lib.rs", &app)]);
    let store = ["Store:1", "Store::save:2", "Store::load:3", "Store::opened:6", "Disk:11", "Disk::size:14", "Disk::save:20", "Disk::opened:21", "Pen:26", "Pen::save:29"];
    assert_eq!(p.symbols("src/store.rs"), store, "a function of another language is not one of the repo");
    assert_eq!(p.links("src/lib.rs", 7), ["src/lib.rs:Stage::run:2"], "too many types to name them");
    let result = p.1.raw_calls().unwrap().into_iter().find(|call| call.callee == "run").unwrap().result;
    assert_eq!(result, ripgraph::call_result::CallResult::Capped);
    let (dead, ..) = p.1.compute_dead_code_sql(None, true, None).unwrap();
    let dead = dead.unused.iter().chain(&dead.exported_unused).map(|e| &e.symbol);
    let dead: Vec<&str> = dead.filter(|s| s.file_path == "src/lib.rs" && s.name != "start").map(|s| s.qualified_name.as_str()).collect();
    assert!(dead.contains(&"T0::stop") && !dead.iter().any(|name| name.starts_with("Stage") || name.ends_with("::run")), "{dead:?}");
}

#[test]
fn a_call_on_a_rust_trait_reaches_the_types_that_have_it() {
    let app = "\
use crate::store::{Disk, Store};
use std::fmt::Display;

pub struct Core<S, T> {
    store: S,
    all: Vec<S>,
    value: T,
}

impl<S: Store, T: Display> Core<S, T> {
    fn run(&self) {
        self.store.save();
        self.all[0].save();
        self.value.size();
    }
}

impl<S, T> Core<S, T> {
    fn new(store: S, value: T) -> Self {
        Core { store, all: Vec::new(), value }
    }
}

fn of_trait(any: &dyn Store, boxed: Box<dyn Store>, disk: Disk) {
    any.save();
    boxed.load();
    disk.load();
    disk.save();
    disk.opened().size();
}

fn of_parameter<S: Clone + Store, I, G>(one: &S, many: I, make: impl Fn() -> G)
where
    I: IntoIterator<Item = G>,
    G: AsRef<Disk> + Send,
{
    one.save();
    for each in many {
        each.size();
    }
}
";
    let near = "\
use serde::de::Visitor;

pub struct T;

impl T {
    pub fn get(&self) {}
}

pub struct Value<T> {
    inner: T,
}

fn of_library<V: Visitor>(visitor: V) {
    visitor.visit();
}

fn of_any<T>(value: T, held: Value<T>) {
    value.get();
}
";
    let p = project(&[
        ("Cargo.toml", "[package]\nname = \"app\"\n"),
        ("src/lib.rs", "pub mod app;\npub mod near;\npub mod store;\npub mod visit;\n"),
        ("src/store.rs", RUST_STORE),
        ("src/visit.rs", "pub struct Visitor;\n\nimpl Visitor {\n    pub fn visit(&self) {}\n}\n"),
        ("src/app.rs", app),
        ("src/near.rs", near),
    ]);
    let at = |text: &str| p.links_at("src/app.rs", text);
    let save = ["src/store.rs:Disk::save", "src/store.rs:Store::save"];
    assert_eq!(at("any.save"), save, "and not the one of `Pen`");
    assert_eq!(at("self.store.save"), save, "a type parameter has the trait of the `impl` block");
    assert_eq!(at("self.all[0].save"), save);
    assert_eq!(at("one.save"), save);
    assert_eq!(at("each.size"), ["src/store.rs:Disk::size"], "the parameter in the bound of another one");
    assert_eq!(at("self.value.size"), [""; 0], "`Display` is no trait of the repo");
    assert_eq!(at("boxed.load"), ["src/store.rs:Store::load"]);
    assert_eq!(at("disk.load"), ["src/store.rs:Store::load"], "the type has none itself");
    assert_eq!(at("disk.save"), ["src/store.rs:Disk::save"]);
    assert_eq!(at("disk.opened"), ["src/store.rs:Disk::opened", "src/store.rs:Disk::size"]);
    let near = |text: &str| p.links_at("src/near.rs", text);
    assert_eq!(near("visitor.visit"), [""; 0], "a `struct` with the name of a trait of a library");
    assert_eq!(near("value.get"), [""; 0], "a `struct` with the name of the type parameter");
}

#[test]
fn a_library_type_has_the_methods_of_a_rust_trait_in_scope() {
    let ext = "\
use std::process::Command;

pub trait CommandExt: Sized {
    fn line(self, text: &str) -> Self {
        self.word(text)
    }
    fn word(self, text: &str) -> Self;
    fn quiet(self) -> Self;
}

impl CommandExt for Command {
    fn word(self, text: &str) -> Self {
        self.word(text)
    }
    fn quiet(self) -> Self {
        self
    }
}

pub struct Execs;

impl Execs {
    pub fn word(&mut self, text: &str) -> &mut Self {
        self
    }
}

impl CommandExt for &mut Execs {
    fn word(self, text: &str) -> Self {
        self.word(text)
    }
    fn quiet(self) -> Self {
        self
    }
}

macro_rules! rooted {
    ($name:ident) => {
        pub struct $name(String);
    };
}

rooted!(Root);

impl Root {
    pub fn resolve(&self) -> String {
        String::new()
    }
}

pub trait Resolve {
    fn resolve(&self) -> String;
}

impl Resolve for Root {
    fn resolve(&self) -> String {
        self.resolve()
    }
}
";
    let app = "\
use crate::ext::{CommandExt, Execs, Resolve, Root};
use std::process::Command;

fn run(execs: &mut Execs, root: &Root) {
    Command::new(\"a\").line(\"b\").quiet();
    Command::new(\"a\").word(\"b\");
    execs.word(\"c\");
    execs.line(\"d\");
    root.resolve();
}
";
    let p = project(&[
        ("Cargo.toml", "[package]\nname = \"app\"\n"),
        ("src/lib.rs", "pub mod app;\npub mod ext;\npub mod far;\n"),
        ("src/ext.rs", ext),
        ("src/app.rs", app),
        ("src/far.rs", "use std::process::Command;\n\nfn run() {\n    Command::new(\"a\").line(\"b\");\n}\n"),
    ]);
    assert_eq!(p.links("src/app.rs", 5), ["src/ext.rs:Command::quiet:15", "src/ext.rs:CommandExt::line:4"], "`line` gives a `Command` again");
    assert_eq!(p.links("src/app.rs", 6), [""; 0], "a `Command` has a `word` itself, as the one of the trait shows");
    assert_eq!(p.links("src/app.rs", 7), ["src/ext.rs:Execs::word:23"], "its own one comes before that of the trait");
    assert_eq!(p.links("src/app.rs", 8), ["src/ext.rs:CommandExt::line:4"]);
    assert_eq!(p.links("src/app.rs", 9), ["src/ext.rs:Root::resolve:46"], "a macro declares the type");
    assert_eq!(p.links("src/far.rs", 4), [""; 0], "the file does not see the trait");
    let word = ["src/ext.rs:Command::word:12", "src/ext.rs:CommandExt::word:7", "src/ext.rs:Execs::word:29"];
    assert_eq!(p.links("src/ext.rs", 5), word);
}

#[test]
fn a_rust_type_has_nothing_of_a_trait_with_its_name_in_another_file() {
    let editor = "\
pub struct PathSource;

impl PathSource {
    pub fn id(&self) -> u32 {
        2
    }
}

pub enum Source {
    Path(PathSource),
    Other,
}

pub struct Dependency {
    pub source: Source,
}

impl Dependency {
    pub fn id_of(&self) -> u32 {
        match &self.source {
            Source::Path(source) => source.id(),
            Source::Other => 1,
        }
    }
}
";
    let source = "pub trait Source {\n    fn id(&self) -> u32;\n}\n\npub struct Git;\n\nimpl Source for Git {\n    fn id(&self) -> u32 {\n        1\n    }\n}\n\nfn show(source: &dyn Source) {\n    source.id();\n}\n";
    let p = project(&[
        ("Cargo.toml", "[package]\nname = \"app\"\n"),
        ("src/lib.rs", "pub mod editor;\npub mod source;\n"),
        ("src/editor.rs", editor),
        ("src/source.rs", source),
    ]);
    assert_eq!(p.links_at("src/source.rs", "source.id()"), ["src/source.rs:Git::id", "src/source.rs:Source::id"]);
    let links = p.links_at("src/editor.rs", "source.id()");
    assert!(!links.iter().any(|link| link.starts_with("src/source.rs")), "{links:?}");
}

#[test]
fn a_rust_type_has_the_traits_of_its_impl_blocks() {
    let p = project(&[
        ("Cargo.toml", "[package]\nname = \"app\"\n"),
        ("src/lib.rs", "pub mod disk;\npub mod far;\npub mod show;\npub mod store;\n"),
        ("src/store.rs", RUST_STORE),
        ("src/disk.rs", "pub struct Cloud<T>(T);\n"),
        ("src/show.rs", "pub struct Display;\n"),
        ("src/far.rs", "use crate::disk::Cloud;\nuse crate::store::Store;\nuse std::fmt::Display;\n\nimpl<T: Clone> Store for Cloud<T> {\n    fn save(&self) {}\n}\n\nimpl<T> Display for Cloud<T> {\n}\n"),
    ]);
    let symbols = p.1.all_symbols().unwrap();
    let name = |id: Option<i64>| symbols.iter().find(|s| Some(s.id) == id).map_or("", |s| s.qualified_name.as_str());
    let edges = p.1.all_edges().unwrap();
    let bases = edges.iter().filter(|e| e.kind == ripgraph::model::EdgeKind::Inherits);
    let mut bases: Vec<String> = bases.map(|e| format!("{} {} {}:{}", name(e.src_symbol_id), name(e.dst_symbol_id), p.path(e.src_file_id), e.line.unwrap_or(0))).collect();
    bases.sort();
    assert_eq!(bases, ["Cloud Store src/far.rs:5", "Disk Store src/store.rs:19"]);
}

#[test]
fn a_rust_type_parameter_is_what_its_bounds_say() {
    let app = "\
use crate::unit::{Glob, IntoUrl, Packages, Result, Unit, Value};

fn each<I, G>(globs: I)
where
    I: IntoIterator<Item = G>,
    G: AsRef<Glob>,
{
    for glob in globs {
        glob.as_ref().matches();
    }
}

fn with<F>(mut make: F)
where
    F: FnMut(&str) -> Result<Vec<Unit>>,
{
    for unit in make(\"a\").unwrap() {
        unit.build();
    }
}

fn of_value(index: Value<String>, url: String) {
    index.val.into_url();
}

fn of_closure(make: impl Fn() -> Packages) {
    make().build();
}
";
    let unit = "\
pub type Result<T> = std::result::Result<T, String>;

pub struct Glob;

impl Glob {
    pub fn matches(&self) {}
}

pub struct Unit;

impl Unit {
    pub fn build(&self) {}
}

pub struct Packages;

impl Packages {
    pub fn build(&self) {}
}

pub struct Value<T> {
    pub val: T,
}

pub trait IntoUrl {
    fn into_url(self) -> Result<String>;
}

impl<'a> IntoUrl for &'a str {
    fn into_url(self) -> Result<String> {
        Ok(String::new())
    }
}
";
    let p = project(&[
        ("Cargo.toml", "[package]\nname = \"app\"\n"),
        ("src/lib.rs", "pub mod app;\npub mod unit;\n"),
        ("src/unit.rs", unit),
        ("src/app.rs", app),
    ]);
    let at = |text: &str| p.links_at("src/app.rs", text);
    assert_eq!(at("glob.as_ref().matches"), ["src/unit.rs:Glob::matches"]);
    assert_eq!(at("unit.build"), ["src/unit.rs:Unit::build"]);
    assert_eq!(at("make().build"), ["src/unit.rs:Packages::build"]);
    // What the field is depends on the caller.
    assert_eq!(at("index.val.into_url"), ["src/unit.rs:str::into_url"]);
}

const TS_TYPES: &str = "\
import { Server } from './server'

export interface Hooks {
  load(id: string): string
  clear: (kind: string) => void
  readonly onError?: (error: Error) => void
  onClose: ((code: number) => void) | undefined
  onEverythingThatHappens: (
    this: Server, aLongName: Map<string, Server>, anotherLongName: Map<string, Server>, oneMoreLongName: Map<string, Server>,
    last?: number
  ) => void
  done: Handler
  make: new () => Server
  either: string | (() => void)
  nested: { close(): void; open: () => void }
  server: Server
}

export type Transaction = Sender & {
  on(event: 'a'): void
  on(event: 'b'): void
  commit(): Promise<void>
  isActive: () => boolean
  server: Server
  nested: { stop(): void }
}

export interface Sender {
  send(text: string): void
}

export type Handler = (kind: string) => void
";

#[test]
fn the_functions_in_a_typescript_type_are_symbols_and_never_dead() {
    let server = "export class Server {\n  close(): void {}\n}\n";
    let p = project(&[("src/types.ts", TS_TYPES), ("src/server.ts", server), ("src/types.d.ts", "export interface Plain {\n  clear: () => void\n}\n")]);
    let members = ["Hooks::load:4", "Hooks::clear:5", "Hooks::onError:6", "Hooks::onClose:7", "Hooks::onEverythingThatHappens:8"];
    let others = ["Transaction:19", "Transaction::on:20", "Transaction::commit:22", "Transaction::isActive:23", "Sender:28", "Sender::send:29", "Handler:32"];
    assert_eq!(p.symbols("src/types.ts"), [&["Hooks:3"], &members[..], &others].concat());
    assert_eq!(p.symbols("src/types.d.ts"), ["Plain:1", "Plain::clear:2"]);
    let (dead, ..) = p.1.compute_dead_code_sql(None, true, None).unwrap();
    let dead = dead.unused.iter().chain(&dead.exported_unused).map(|e| &e.symbol);
    let dead: Vec<&str> = dead.filter(|s| s.kind == ripgraph::model::SymbolKind::Method).map(|s| s.qualified_name.as_str()).collect();
    assert_eq!(dead, ["Server::close"]);
}

#[test]
fn a_call_on_a_typescript_type_leads_to_its_member() {
    let app = "\
import type { Hooks, Transaction } from './types'
import { Logger } from '@lib/log'

export function run(hooks: Hooks, tx: Transaction, any) {
  hooks.load('a')
  hooks.clear('b')
  hooks.onError?.(new Error())
  hooks.onEverythingThatHappens(new Map(), new Map(), new Map())
  hooks.server.close()
  tx.commit()
  tx.isActive()
  tx.server.close() // of a type
  any.isActive()
  any.onError()
}

export class Mine implements Hooks {
  logger = new Logger()
  load(id: string) { return id }
  clear(kind: string) { this.logger.error(kind) }
}

export interface Small extends Hooks {
  clear: (kind: string) => void
}
";
    let server = "export class Server {\n  close(): void {}\n}\n";
    let logger = "export class Logger {\n  error(text: string) {}\n}\n";
    let other = "export type Logger = {\n  error: (text: string) => void\n}\n";
    let p = project(&[("src/types.ts", TS_TYPES), ("src/app.ts", app), ("src/server.ts", server), ("log/logger.ts", logger), ("src/kafka.ts", other)]);
    let at = |text: &str| p.links_at("src/app.ts", text);
    assert_eq!(at("hooks.load('a')"), ["src/app.ts:Mine::load", "src/types.ts:Hooks::load"]);
    assert_eq!(at("hooks.clear('b')"), ["src/app.ts:Mine::clear", "src/types.ts:Hooks::clear"], "the one of `Small` has no code");
    assert_eq!(at("hooks.onError?.("), ["src/types.ts:Hooks::onError"]);
    assert_eq!(at("hooks.onEverythingThatHappens("), ["src/types.ts:Hooks::onEverythingThatHappens"]);
    assert_eq!(at("hooks.server.close()"), ["src/server.ts:Server::close"]);
    assert_eq!(at("tx.commit()"), ["src/types.ts:Transaction::commit"]);
    assert_eq!(at("tx.isActive()"), ["src/types.ts:Transaction::isActive"]);
    assert_eq!(at("tx.server.close()"), ["src/server.ts:Server::close"]);
    assert_eq!(at("any.isActive()"), [""; 0], "only the type of the value leads to a member without code");
    assert_eq!(at("any.onError()"), [""; 0]);
    assert_eq!(at("this.logger.error(kind)"), ["log/logger.ts:Logger::error"], "the class has the code");
}

#[test]
fn a_typescript_object_has_the_functions_of_its_type() {
    let control = "\
export interface Control {
  start: (x: number) => void
  stop(): void
  other?: () => void
}

export declare function pick(): any

export function use(control: Control) {
  control.start(1)
  control.stop()
  control.other?.()
}
";
    let made = "\
import type { Control } from './control'
import type { Control as Dial } from './dial'
import { Wrapper } from './wrapper'

export class Maker {
  kept: Control = { start() {}, stop() {} }
  make(): Control {
    return {
      start: (x: number) => this.go(x),
      stop() {},
      other: helper,
    }
  }
  go(x: number) {}
}

function helper() {}

export async function build(): Promise<Control | undefined> {
  const made: Control = { start() {}, stop, other: () => {} }
  return made
  function stop() {}
}

export const arrow = (): Control => ({ start() {}, stop() {} })

export const dial: Dial = { start() {}, stop() {} }

export const wrapper = { start() {}, stop() {} } as Wrapper

export const plain = { start() {}, stop() {} }
";
    let dial = "export interface Control {\n  start(): void\n  stop(): void\n}\n";
    let wrapper = "export class Wrapper {\n  start() {}\n  stop() {}\n}\n\nexport function wrapped(wrapper: Wrapper) {\n  wrapper.start()\n}\n";
    let test = "\
import { use, pick, type Control } from '../src/control'

test('uses it', () => {
  const fake: Control = { start() {}, stop() {} }
  const some: Control = pick()
  some.start(2)
  fake.stop()
})
";
    let shared = "import type { Control } from '../src/control'\n\nexport const shared: Control = { start() {}, stop() {} }\n";
    let other = "\
import { shared } from './shared'
import { pick, type Control } from '../src/control'

test('shares it', () => {
  const some: Control = pick()
  some.start(3)
  shared.stop()
})
";
    let p = project(&[
        ("src/control.ts", control),
        ("src/made.ts", made),
        ("src/dial.ts", dial),
        ("src/wrapper.ts", wrapper),
        ("test/control.test.ts", test),
        ("test/shared.ts", shared),
        ("test/other.test.ts", other),
    ]);
    let at = |text: &str| p.links_at("src/control.ts", text);
    let started = ["src/control.ts:Control::start", "src/made.ts:Maker::kept::start", "src/made.ts:Maker::make::start", "src/made.ts:arrow::start", "src/made.ts:build::made::start"];
    assert_eq!(at("control.start(1)"), started, "not the objects of another type with this name, of a class, and of no type");
    let stopped = ["src/control.ts:Control::stop", "src/made.ts:Maker::kept::stop", "src/made.ts:Maker::make::stop", "src/made.ts:arrow::stop", "src/made.ts:build::stop"];
    assert_eq!(at("control.stop()"), stopped);
    assert_eq!(at("control.other?.()"), ["src/control.ts:Control::other", "src/made.ts:build::made::other", "src/made.ts:helper"]);
    assert_eq!(p.links_at("src/wrapper.ts", "wrapper.start()"), ["src/wrapper.ts:Wrapper::start"]);
    // A test has its own objects and those of the files that tests import.
    let in_test = [&started[..], &["test/control.test.ts:test(\"uses it\")::fake::start", "test/shared.ts:shared::start"]].concat();
    assert_eq!(p.links_at("test/control.test.ts", "some.start(2)"), in_test);
    assert_eq!(p.links_at("test/control.test.ts", "fake.stop()"), ["src/control.ts:Control::stop", "test/control.test.ts:test(\"uses it\")::fake::stop"]);
    assert_eq!(p.links_at("test/other.test.ts", "some.start(3)"), [&started[..], &["test/shared.ts:shared::start"]].concat());
    assert_eq!(p.links_at("test/other.test.ts", "shared.stop()"), ["test/shared.ts:shared::stop"]);
}

#[test]
fn a_typescript_object_keeps_its_name_and_its_declared_type() {
    let control = "\
export interface Control {
  start(x: number): void
  stop(): void
}

export class Wrapper {
  start() {}
  stop() {}
}

export const base = { start() {}, stop() {} }
";
    let app = "\
import { base, Wrapper, type Control } from './control'

export const more = { start() {} } satisfies Partial<Control>
export const fixed = { start() {}, inner: { deep() {} } } as const
const wrapped = ({ start() {} } as unknown) as Wrapper
const empty: Control = {} as any
const open: any = {} as any

function run() {
  const spread: Control = { ...base, stop: () => {} }
  more.start(1)
  fixed.start(2)
  wrapped.start(3)
  wrapped.stop()
  empty.start(4)
  spread.start(5)
  spread.stop()
  open.deep()
}
";
    let p = project(&[("src/control.ts", control), ("src/app.ts", app)]);
    let names = ["more:3", "more::start:3", "fixed:4", "fixed::inner::deep:4", "fixed::start:4", "wrapped::start:5", "run:9", "run::spread::stop:10"];
    assert_eq!(p.symbols("src/app.ts"), names);
    let at = |text: &str| p.links_at("src/app.ts", text);
    assert_eq!(at("more.start(1)"), ["src/app.ts:more::start"], "it only has to fit the type");
    assert_eq!(at("fixed.start(2)"), ["src/app.ts:fixed::start"]);
    assert_eq!(at("wrapped.start(3)"), ["src/app.ts:wrapped::start", "src/control.ts:Wrapper::start"]);
    assert_eq!(at("wrapped.stop()"), ["src/control.ts:Wrapper::stop"]);
    assert_eq!(at("empty.start(4)"), ["src/app.ts:more::start", "src/control.ts:Control::start"]);
    assert_eq!(at("spread.start(5)"), ["src/app.ts:more::start", "src/control.ts:Control::start"]);
    assert_eq!(at("spread.stop()"), ["src/app.ts:run::spread::stop", "src/control.ts:Control::stop"], "no other object than this one");
}

/// TypeScript: `App["scene"]` is what `App` gives its `scene`: a type, or a function of the class.
#[test]
fn a_typescript_type_named_by_a_member_is_followed() {
    let app = "import { Scene } from './scene'

export default class App {
  public scene: Scene
  public theme = load()
  public getName: Api['getName'] = () => 'app'
  constructor() {
    this.scene = new Scene()
  }
  getFiles() {
    return 1
  }
}
";
    let types = "import type App from './app'
import type { Scene } from './scene'

type Editor = InstanceType<typeof App>

export type Props = {
  scene: App[\"scene\"]
  part: Pick<Scene, 'getSelected' | 'move'> | null
  whole: Omit<Scene, 'move'>
}

export interface Api {
  getFiles: InstanceType<typeof App>['getFiles']
  files: Editor[\"getFiles\"]
  view: Editor['scene']
  theme: App['theme']
  getName: () => string
}

export interface Shown {
  viewport: string
  scene: 'light' | 'dark'
}
";
    let using = "import { getSelected, getFiles } from './selection'
import type { Api, Props } from './types'
import type App from './app'

export function use(props: Props, api: Api, scene: App['scene'], view: App['scene'] | undefined) {
  props.scene.getSelected(1)
  props.part.getSelected(2)
  props.whole.getSelected(3)
  api.getFiles()
  api.files()
  api.view.getSelected(4)
  api.theme()
  scene.getSelected(5)
  view.getSelected(6)
  getSelected(7)
}
";
    let p = project(&[
        ("package.json", "{}"),
        ("app.ts", app),
        ("types.ts", types),
        ("use.ts", using),
        ("scene.ts", "export class Scene {\n  getSelected(id: number) {\n    return id\n  }\n  move() {}\n}\n"),
        ("selection.ts", "export const getSelected = (id: number) => id\n\nexport const getFiles = () => 2\n"),
        ("other.ts", "export class Other {\n  theme() {}\n}\n"),
    ]);
    for at in 1..=6 {
        assert_eq!(p.links_at("use.ts", &format!("getSelected({at})")), ["scene.ts:Scene::getSelected"], "{at}");
    }
    assert_eq!(p.links_at("use.ts", "getSelected(7)"), ["selection.ts:getSelected"]);
    assert_eq!(p.links_at("use.ts", "api.getFiles()"), ["app.ts:App::getFiles"]);
    assert_eq!(p.links_at("use.ts", "api.files()"), ["app.ts:App::getFiles"]);
    assert_eq!(p.links_at("use.ts", "api.theme()"), [""; 0], "a member without a known type is no function of another class");
}

/// TypeScript: of the types that a member has in several places, the one with the called function. A variable has the name of a
/// member elsewhere by chance, when its file has the function.
#[test]
fn a_typescript_member_has_the_type_that_fits_the_call() {
    let view = "export class View {\n  move() {}\n}\n\nexport class Small {\n  draw() {}\n}\n";
    let types = "import type { View, Small } from './view'

export type Host = { viewport: View; controller: AbortController }

export type Theme = { viewport: string }

export type Map = { viewport: Small | null }
";
    let using = "export const drag = () => {
  const controller = memo(() => {
    const begin = (at: number) => at
    return { begin }
  })
  const other = memo(() => 1)
  return () => {
    controller.begin(1)
    other.app.viewport.move()
    other.app.viewport.stop()
  }
}
";
    let p = project(&[("package.json", "{}"), ("view.ts", view), ("types.ts", types), ("use.ts", using), ("stop.ts", "export class Stopper {\n  move() {}\n}\n")]);
    assert_eq!(p.links_at("use.ts", "viewport.move()"), ["view.ts:View::move"]);
    assert_eq!(p.links_at("use.ts", "viewport.stop()"), [""; 0]);
    assert_eq!(p.links_at("use.ts", "controller.begin(1)"), ["use.ts:drag::begin"]);

    // A variable is what its maker gives, not the one `server` of several types that has an `inject()`.
    let types = "export interface App {
  inject(): void
}

export interface Reply {
  server: App
}

export interface Socket {
  server: string
}
";
    let app = "function make () {
  const app = { inject }
  return app
  function inject () {}
}
module.exports = make
";
    let using = "const make = require('./app')
const server = make()
server.inject()
";
    let p = project(&[("package.json", "{}"), ("types.d.ts", types), ("app.js", app), ("use.js", using)]);
    assert_eq!(p.links_at("use.js", "server.inject()"), ["app.js:make::inject"]);
}

#[test]
fn a_guess_by_the_name_of_a_typescript_member_needs_types_that_are_all_known() {
    let types = "import type { Socket } from 'node:net'

export class TcpSocket {
  once() {}
}

export class Timer {
  once() {}
}

export interface App {
  listen(): void
}

export type Pane = { width: number }

export class View {
  move() {}
}

export interface Request { socket: Socket; app: App; viewport: View }

export interface Client { socket: TcpSocket; app: string; viewport: Pane }

export class Grpc {
  on() {}
}

export type Options = { call: EventEmitter }
";
    let service = "export interface Service {\n  listen(): void\n}\n";
    let using = "import type { Service } from './service'

class Helper {
  static move() {}
  on() {}
}

const context = {} as { app: Service }

export function start (req: any, call) {
  context.app.listen()
  req.viewport.move()
  call.on()
}
";
    let elsewhere = "export class Mover {\n  static move() {}\n}\n";
    let use_static = "import { Mover } from './mover'\n\nexport function go (req: any) {\n  Mover.move()\n  req.viewport.move()\n  req.socket.once()\n}\n";
    let p = project(&[("package.json", "{}"), ("types.ts", types), ("service.ts", service), ("use.ts", using), ("mover.ts", elsewhere), ("go.ts", use_static)]);
    assert_eq!(p.links_at("go.ts", "socket.once()"), [""; 0], "the `Socket` of Node can have one");
    assert_eq!(p.links_at("use.ts", "app.listen()"), ["service.ts:Service::listen"], "the one that the file knows");
    assert_eq!(p.links_at("use.ts", "viewport.move()"), ["types.ts:View::move"]);
    assert_eq!(p.links_at("go.ts", "viewport.move()"), ["types.ts:View::move"], "a static `move` is on no value");
    assert_eq!(p.links_at("use.ts", "call.on()"), [""; 0], "a method of a class is not a function of the file");
}

/// `{ isOn: this.isOn }` for a declared type hands on the method, so a call through the type runs it.
#[test]
fn a_typescript_object_can_have_methods_of_this() {
    let machine = "export interface Api { isOn: () => boolean; stop(): void; name: () => string }

export class Machine {
  kept: Api = { isOn: this.isOn, stop: this.halt, name: name }
  isOn = () => { return true }
  halt() {}
  name() { return '' }
  api(): Api {
    return { isOn: this.isOn, stop: this.halt.bind(this), name: () => '' }
  }
  loose() {
    return { isOn: this.hidden }
  }
  hidden() {}
}

export class Other {
  isOn() {}
  halt() {}
}

function name() { return 'x' }
";
    let using = "import type { Api } from './machine'

export function go (api: Api | null) {
  api?.isOn()
  api.stop()
  api.name()
}
";
    let p = project(&[("package.json", "{}"), ("machine.ts", machine), ("use.ts", using)]);
    assert_eq!(p.links_at("use.ts", "api?.isOn()"), ["machine.ts:Api::isOn", "machine.ts:Machine::isOn"]);
    assert_eq!(p.links_at("use.ts", "api.stop()"), ["machine.ts:Api::stop", "machine.ts:Machine::halt"]);
    let names = p.links_at("use.ts", "api.name()");
    assert!(names.contains(&"machine.ts:name".to_string()) && !names.contains(&"machine.ts:Machine::name".to_string()), "{names:?}");
}

/// `Koa["session"]` is a type of the library, whatever a type of the project has under that name.
#[test]
fn a_member_of_a_type_of_a_library_is_one_of_the_library() {
    let session = "export class Session {\n  save() {}\n}\n\nexport interface App { session: Session }\n";
    let using = "import type { Koa } from 'koa'
import type { App } from './session'

export const one = (s: Koa['session']) => s.save()
export const two = (t: App['session']) => t.save()
";
    let p = project(&[("package.json", "{}"), ("session.ts", session), ("use.ts", using)]);
    assert_eq!(p.links_at("use.ts", "s.save()"), [""; 0]);
    assert_eq!(p.links_at("use.ts", "t.save()"), ["session.ts:Session::save"]);
}

/// A variable that holds a function hides the function of that name, where it holds.
#[test]
fn a_rust_variable_hides_a_function() {
    let text = "pub struct Filter(Box<dyn Fn(u32) -> bool>);
pub struct Walk { check: Option<Filter>, all: Vec<fn(u32) -> bool> }

impl Walk {
    fn run(&self, ent: u32) -> bool {
        if let Some(Filter(check)) = &self.check {
            if check(ent + 1) { return true; }
        }
        for check in &self.all { check(ent + 2); }
        let all = self.all.iter().map(|check| check(ent + 3)).count();
        let Some(check) = self.all.first() else { return false };
        assert!(check(ent + 5));
        check(ent + 6)
    }

    fn given(&self, check: impl Fn(u32) -> bool) -> bool { check(7) }

    fn made(&self) -> bool {
        let check = |at: u32| at > 1;
        check(8)
    }

    fn named(&self) -> bool {
        let check = check(9);
        check
    }

    fn short(&self) -> bool { let check = check(10); check }
}

fn check(at: u32) -> bool { at > 2 }
";
    let p = project(&[("Cargo.toml", "[package]\nname = \"app\"\n"), ("src/lib.rs", text)]);
    for hidden in ["ent + 1", "ent + 2", "ent + 3", "ent + 5", "ent + 6", "check(7)", "check(8)"] {
        assert_eq!(p.links_at("src/lib.rs", hidden), [""; 0], "{hidden}");
    }
    for free in ["check(9)", "check(10)"] {
        assert_eq!(p.links_at("src/lib.rs", free), ["src/lib.rs:check"], "{free}");
    }
}

/// Two blocks of tests, or two functions, can each have a class of one name.
#[test]
fn a_typescript_class_is_the_one_of_the_nearest_block() {
    let text = "class Model { top() {} }

describe('one', () => {
  class Model { save() {} }
  interface Shape { a: string }

  it('a', () => {
    const first = new Model()
    first.save()
    take(Model, 1)
    let shape1: Shape
    Model.make(1)
  })
})

describe('two', () => {
  class Model { save() {} static make(at: number) {} }
  interface Shape { b: string }

  it('b', () => {
    const second = new Model()
    second.save()
    take(Model, 2)
    let shape2: Shape
    Model.make(2)
  })
})

describe('three', () => {
  it('c', () => { take(Model, 3) })
})

function four() {
  class Model {}
  take(Model, 4)
}
";
    let p = project(&[("package.json", "{}"), ("a.spec.ts", text)]);
    let at = |text: &str| {
        let links = p.links_at("a.spec.ts", text);
        links.iter().map(|link| link.trim_start_matches("a.spec.ts:describe:").to_string()).collect::<Vec<_>>()
    };
    assert_eq!(at("first = new Model()"), ["one::Model"]);
    assert_eq!(at("first.save()"), ["one::Model::save"]);
    assert_eq!(at("take(Model, 1)"), ["one::Model"]);
    assert_eq!(at("shape1: Shape"), ["one::Shape"]);
    assert_eq!(at("Model.make(1)"), [""; 0], "the class here has no `make`");
    assert_eq!(at("second = new Model()"), ["two::Model"]);
    assert_eq!(at("second.save()"), ["two::Model::save"]);
    assert_eq!(at("take(Model, 2)"), ["two::Model"]);
    assert_eq!(at("shape2: Shape"), ["two::Shape"]);
    assert_eq!(at("Model.make(2)"), ["two::Model", "two::Model::make"]);
    assert_eq!(at("take(Model, 3)"), ["a.spec.ts:Model"]);
    let four = text.lines().position(|line| line.contains("take(Model, 4)")).unwrap();
    assert_eq!(p.links("a.spec.ts", four + 1), [format!("a.spec.ts:Model:{four}")]);
}

/// The methods of a class in a function see the locals of the function.
#[test]
fn a_typescript_class_in_a_function_sees_its_locals() {
    let text = "export function make() {
  const wait = (at: number) => at
  const check = () => true

  class Task {
    run() {
      wait(1)
      const again = () => wait(2)
      return this.on(check)
    }
    own() {
      const wait = (at: number) => at
      wait(3)
    }
  }
  return Task
}

export class Other {
  run() { wait(4) }
}
";
    let p = project(&[("package.json", "{}"), ("a.ts", text)]);
    assert_eq!(p.links_at("a.ts", "      wait(1)"), ["a.ts:make::wait"]);
    assert!(p.links_at("a.ts", "wait(2)").contains(&"a.ts:make::wait".to_string()));
    assert_eq!(p.links_at("a.ts", "this.on(check)"), ["a.ts:make::check"]);
    assert_eq!(p.links_at("a.ts", "wait(3)"), ["a.ts:Task::own::wait"]);
    assert_eq!(p.links_at("a.ts", "wait(4)"), [""; 0]);
}

#[test]
fn a_function_handed_to_a_constructor_is_used() {
    let text = "export const LIMIT = 3
export function main() {
  const change = () => 1
  return new Panel(LIMIT, change, { change }, 'main')
}
";
    let p = project(&[("package.json", "{}"), ("a.ts", text)]);
    assert_eq!(p.links_at("a.ts", "new Panel"), ["a.ts:LIMIT", "a.ts:main::change"]);
}

/// Where a local function stands is no call of it. Who calls the function around it still counts for what it calls.
#[test]
fn a_local_function_is_not_its_own_caller() {
    let text = "export function save() {}
export function outer() {
  function unused() { save() }
}
";
    let p = project(&[("package.json", "{}"), ("a.ts", text)]);
    let impact = |name: &str| p.1.load_impact_subgraph(name, 2, ripgraph::model::ImpactDirection::Both).unwrap().compute_impact(name, 2).unwrap();
    assert_eq!(impact("a.ts:outer::unused").hop1_callers.len(), 0);
    let report = impact("a.ts:save");
    let names = |callers: &[ripgraph::model::ImpactCaller]| callers.iter().filter_map(|c| c.symbol.as_ref().map(|s| s.qualified_name.clone())).collect::<Vec<_>>();
    assert_eq!((names(&report.hop1_callers), names(&report.hop2_callers)), (vec!["outer::unused".to_string()], vec!["outer".to_string()]));
}

/// `setUp.call(this)` runs `setUp`; `() => Orders` and `make<App>` hand it on.
#[test]
fn a_typescript_function_is_used_by_call_and_as_an_arrow_body() {
    let text = "export function setUp(this: any, at: number) {}
export class Orders {}
function make<T>(): T { return null as T }
class Task { call(at: number) {} }
const made = (at: number) => new Task()

export class Users {
  constructor(@Inject(forwardRef(() => Orders)) orders: any) {}

  start(task: Task) {
    setUp.call(this, 1)
    setUp.apply(this, [2])
    task.call(3)
    made(1).call(4)
    const later = () => near
    const same = (setUp: any) => setUp
    take(make<Users>)
    function near() {}
  }
}
";
    let p = project(&[("package.json", "{}"), ("a.ts", text)]);
    assert_eq!(p.links_at("a.ts", "() => Orders"), ["a.ts:Orders"]);
    assert_eq!(p.links_at("a.ts", "setUp.call(this, 1)"), ["a.ts:setUp"]);
    assert_eq!(p.links_at("a.ts", "setUp.apply(this, [2])"), ["a.ts:setUp"]);
    assert_eq!(p.links_at("a.ts", "task.call(3)"), ["a.ts:Task::call"]);
    assert!(p.links_at("a.ts", "made(1).call(4)").contains(&"a.ts:Task::call".to_string()));
    assert!(p.links_at("a.ts", "() => near").contains(&"a.ts:Users::start::near".to_string()));
    assert!(!p.links_at("a.ts", "(setUp: any) => setUp").contains(&"a.ts:setUp".to_string()), "its own parameter");
    assert!(p.links_at("a.ts", "make<Users>").contains(&"a.ts:make".to_string()));
}

/// `trim(x)` is a call of a function of the project, `x.trim()` mostly one of the library.
#[test]
fn a_function_with_an_everyday_name_has_its_callers() {
    let js = "export function trim(text) { return text }

export function read(lines) {
  const slice = (at) => lines[at]
  trim(lines[0])
  slice(1)
  'a b'.trim()
  lines.slice(2)
  return [' a'].slice(3)
}

export function expect(value) { return value }
";
    let spec = "import { read } from './text'

it('reads', () => {
  expect(read(['a'])).toBe('a')
})
";
    let python = "def join(parts):
    return parts

def run(parts):
    join(parts)
    ', '.join(parts)
    parts.join()
    return len(parts)
";
    let rust = "pub fn contains(text: &str) -> bool { text.is_empty() }

pub fn run(text: &str) -> bool {
    assert!(contains(text));
    assert!(text.contains('a'));
    contains(text)
}
";
    let p = project(&[("package.json", "{}"), ("text.js", js), ("text.spec.js", spec), ("text.py", python), ("Cargo.toml", "[package]\nname = \"app\"\n"), ("src/lib.rs", rust)]);
    assert_eq!(p.links_at("text.js", "trim(lines[0])"), ["text.js:trim"]);
    assert_eq!(p.links_at("text.js", "slice(1)"), ["text.js:read::slice"]);
    assert_eq!(p.links_at("text.js", "'a b'.trim()"), [""; 0]);
    assert_eq!(p.links_at("text.js", "lines.slice(2)"), [""; 0]);
    assert_eq!(p.links_at("text.js", "[' a'].slice(3)"), [""; 0]);
    assert_eq!(p.links_at("text.spec.js", "expect(read"), ["text.js:read"], "the `expect` of the test library");
    assert_eq!(p.links("text.py", 5), ["text.py:join:1"]);
    assert_eq!((p.links("text.py", 6), p.links("text.py", 7)), (vec![], vec![]));
    assert_eq!(p.links("src/lib.rs", 4), ["src/lib.rs:contains:1"]);
    assert_eq!(p.links("src/lib.rs", 5), [""; 0]);
    assert_eq!(p.links("src/lib.rs", 6), ["src/lib.rs:contains:1"]);
}

/// The tests of a function see its locals, those of another function do not.
#[test]
fn a_test_in_a_function_sees_the_locals_of_the_function() {
    let text = "export function tests() {
  const open = (path: string) => path

  beforeAll(() => { open('/first') })

  describe('cross', () => {
    const close = (path: string) => path

    beforeEach(() => { close('/each') })
    it('a', () => { open('/a'); close('/b') })
  })
}

export function others() {
  const open = (path: string) => path

  describe('cross', () => {
    it('a', () => { open('/c'); close('/d') })
  })
}

export class Suite {
  port() { return 1 }

  run() {
    describe('suite', () => {
      it('b', () => { this.port() })
    })
  }
}
";
    let p = project(&[("package.json", "{}"), ("a.spec.ts", text)]);
    let opened = ["a.spec.ts:tests::open"];
    let closed = ["a.spec.ts:tests::close"];
    assert_eq!(p.links_at("a.spec.ts", "open('/first')"), opened);
    assert_eq!(p.links_at("a.spec.ts", "close('/each')"), closed);
    assert_eq!(p.links_at("a.spec.ts", "open('/a')"), ["a.spec.ts:tests::close", "a.spec.ts:tests::open"]);
    assert_eq!(p.links_at("a.spec.ts", "open('/c')"), ["a.spec.ts:others::open"]);
    assert_eq!(p.links_at("a.spec.ts", "this.port()"), ["a.spec.ts:Suite::port"]);
    let all = p.1.all_symbols().unwrap();
    let first = p.1.all_edges().unwrap().into_iter().find(|e| e.line == Some(4)).unwrap();
    let caller = all.iter().find(|s| Some(s.id) == first.src_symbol_id).map(|s| s.qualified_name.as_str());
    assert_eq!(caller, Some("tests"), "a hook has no name of its own");
}

#[test]
fn a_member_call_means_a_plain_function_only_of_its_maker() {
    let text = "const store = (() => {
  const loadAll = () => 1
  return { loadAll }
})()

function useDrag() {
  function stop() {}
  return { stop }
}

function Widget() {}
function paint() {}
Widget.prototype.paint = paint

function disable() {}
function exit() {}
function open() {}
exports.open = open

function run(gl, flag) {
  const drag = useDrag()
  drag.stop()
  useDrag().stop()
  store.loadAll()
  const w = new Widget()
  w.paint()
  exports.open()
  gl.disable(flag)
  gl.stop(flag)
  process.exit(1)
}
";
    let p = project(&[("package.json", "{}"), ("a.js", text)]);
    assert_eq!(p.links_at("a.js", "drag.stop()"), ["a.js:useDrag::stop"]);
    assert_eq!(p.links_at("a.js", "useDrag().stop()"), ["a.js:useDrag", "a.js:useDrag::stop"]);
    assert_eq!(p.links_at("a.js", "store.loadAll()"), ["a.js:loadAll"]);
    assert_eq!(p.links_at("a.js", "w.paint()"), ["a.js:paint"]);
    assert_eq!(p.links_at("a.js", "exports.open()"), ["a.js:open"]);
    for call in ["gl.disable(flag)", "gl.stop(flag)", "process.exit(1)"] {
        assert_eq!(p.links_at("a.js", call), [""; 0], "{call}");
    }
}

#[test]
fn a_typescript_function_with_the_type_of_a_member_is_that_function() {
    let app = "export class App {\n  inject(url: string) {}\n}\n";
    let text = "import { App } from './app'

describe('inject', () => {
  const inject: App['inject'] = (...args) => run(args)
  const other: App['inject'] = make()

  it('works', () => {
    inject('/a')
    other('/b')
  })
})
";
    let p = project(&[("package.json", "{}"), ("app.ts", app), ("app.spec.ts", text)]);
    assert_eq!(p.links_at("app.spec.ts", "inject('/a')"), ["app.spec.ts:describe:inject::inject"]);
    assert_eq!(p.links_at("app.spec.ts", "other('/b')"), [""; 0]);
}

#[test]
fn a_heading_names_a_typescript_member_only_by_a_name_of_its_own() {
    let types = "export interface Options {\n  timeout: () => number\n  onClose: () => void\n  onOpen: () => void\n}\n\nexport class Door {\n  onOpen() {}\n}\n";
    let docs = "# Options\n\n## timeout\n\nText.\n\n## onClose\n\nText.\n\n## onOpen\n\nText.\n";
    let p = project(&[("src/types.ts", types), ("docs/options.md", docs)]);
    assert_eq!(p.links("docs/options.md", 3), [""; 0], "a plain word");
    assert_eq!(p.links("docs/options.md", 7), ["src/types.ts:Options::onClose:3"]);
    assert_eq!(p.links("docs/options.md", 11), ["src/types.ts:Door::onOpen:8"], "the one with code");
}
