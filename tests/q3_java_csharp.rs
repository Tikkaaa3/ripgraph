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
fn q3_java_receivers_ctors_inheritance_enum_chains_outline_anon_and_method_refs() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "src/pkg/IOCase.java",
        r#"package pkg;
public enum IOCase {
    SENSITIVE {
        public int hiddenOverride() { return 1; }
    },
    SYSTEM;
    public boolean checkEquals(String a, String b) { return a.equals(b); }
}
"#,
    );
    write_file(
        &tmp,
        "src/pkg/Runner.java",
        r#"package pkg;
public interface Runner {
    void start();
    private void secret() {}
}
"#,
    );
    write_file(
        &tmp,
        "src/pkg/MyTag.java",
        r#"package pkg;
public @interface MyTag {
    String label() default "";
}
"#,
    );
    write_file(
        &tmp,
        "src/pkg/Pair.java",
        r#"package pkg;
public record Pair(Helper left, int right) {}
"#,
    );
    write_file(
        &tmp,
        "src/pkg/Base.java",
        r#"package pkg;
public class Base {
    public Base(int id) {}
    protected void baseWork() {}
}
"#,
    );
    write_file(
        &tmp,
        "src/pkg/Helper.java",
        r#"package pkg;
public class Helper {
    public static final int MAX = 10;
    public Helper() {}
    public Helper(int n) {}
    public static Helper create() { return new Helper(1); }
    public void ping() {}
    public void handleError() {}
}
"#,
    );
    write_file(
        &tmp,
        "src/pkg/Service.java",
        r#"package pkg;
public class Service extends Base implements Runner {
    private final Helper fieldHelper = new Helper(5);
    public Service(int id) {
        super(id);
    }
    public Service() {
        this(42);
    }
    @Override
    public void start() {
        super.baseWork();
        baseWork();
    }
    public void execute(final Helper paramHelper, final Pair pair) {
        final Helper localH = new Helper(1);
        var createdH = Helper.create();
        localH.ping();
        createdH.ping();
        paramHelper.ping();
        fieldHelper.ping();
        pair.left.ping();
        IOCase.SYSTEM.checkEquals("a", "b");
        Runnable r = new Runnable() {
            public void run() {
                localH.handleError();
            }
        };
        java.util.function.Consumer<Helper> ref1 = Helper::ping;
        java.util.function.Supplier<Helper> ref2 = Helper::new;
        Runnable ref3 = this::start;
    }
}
"#,
    );

    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let store = GraphStore::open(tmp.path()).unwrap();
    let syms = store.all_symbols().unwrap();
    let edges = store.all_edges().unwrap();

    // Q3.3 exported from modifiers (interface method implicitly public, private not exported)
    let runner_start = syms
        .iter()
        .find(|s| s.qualified_name == "Runner::start")
        .unwrap();
    assert!(runner_start.exported, "Java interface method must be exported");
    let runner_secret = syms
        .iter()
        .find(|s| s.qualified_name == "Runner::secret")
        .unwrap();
    assert!(!runner_secret.exported, "Java private interface method must not be exported");

    // Q3.6 outline members (non-callable Field, annotation type/element, record components, no anon leak)
    assert!(syms.iter().any(|s| s.name == "MAX" && s.kind == SymbolKind::Field));
    assert!(syms.iter().any(|s| s.name == "SYSTEM" && s.kind == SymbolKind::Field));
    assert!(syms.iter().any(|s| s.name == "MyTag" && s.kind == SymbolKind::Interface));
    assert!(syms.iter().any(|s| s.name == "label" && s.qualified_name == "MyTag::label"));
    assert!(syms.iter().any(|s| s.name == "left" && s.qualified_name == "Pair::left" && s.kind == SymbolKind::Field));
    assert!(
        !syms.iter().any(|s| s.qualified_name == "Service::run"),
        "anonymous class method `run` must NOT leak out as Service::run"
    );
    assert!(
        !syms.iter().any(|s| s.qualified_name == "IOCase::hiddenOverride"),
        "enum constant body method must NOT leak out as IOCase::hiddenOverride"
    );

    // Q3.3 Inheritance edges: Service -> Base, Service -> Runner
    let svc_cls = syms
        .iter()
        .find(|s| s.name == "Service" && s.kind == SymbolKind::Class)
        .unwrap();
    let base_cls = syms
        .iter()
        .find(|s| s.name == "Base" && s.kind == SymbolKind::Class)
        .unwrap();
    let runner_iface = syms
        .iter()
        .find(|s| s.name == "Runner" && s.kind == SymbolKind::Interface)
        .unwrap();
    assert!(edges.iter().any(|e| e.kind == EdgeKind::Inherits && e.src_symbol_id == Some(svc_cls.id) && e.dst_symbol_id == Some(base_cls.id)));
    assert!(edges.iter().any(|e| e.kind == EdgeKind::Inherits && e.src_symbol_id == Some(svc_cls.id) && e.dst_symbol_id == Some(runner_iface.id)));

    // Q3.2 `super(id)` -> Base::Base(int), `this(42)` -> Service::Service(int)
    let base_ctor = syms.iter().find(|s| s.qualified_name == "Base::Base").unwrap();
    let svc_ctor_1 = syms
        .iter()
        .find(|s| s.qualified_name == "Service::Service" && s.signature.contains("int id"))
        .unwrap();
    let svc_ctor_0 = syms
        .iter()
        .find(|s| s.qualified_name == "Service::Service" && s.signature.contains("()"))
        .unwrap();
    assert!(
        edges.iter().any(|e| e.kind == EdgeKind::Calls && e.src_symbol_id == Some(svc_ctor_1.id) && e.dst_symbol_id == Some(base_ctor.id)),
        "super(id) must resolve to Base::Base"
    );
    assert!(
        edges.iter().any(|e| e.kind == EdgeKind::Calls && e.src_symbol_id == Some(svc_ctor_0.id) && e.dst_symbol_id == Some(svc_ctor_1.id)),
        "this(42) must resolve to 1-arg Service::Service(int)"
    );

    // Q3.3 `super.baseWork()` and bare `baseWork()` in Service::start -> Base::baseWork
    let svc_start = syms.iter().find(|s| s.qualified_name == "Service::start").unwrap();
    let base_work = syms.iter().find(|s| s.qualified_name == "Base::baseWork").unwrap();
    let base_work_calls: Vec<_> = edges
        .iter()
        .filter(|e| e.kind == EdgeKind::Calls && e.src_symbol_id == Some(svc_start.id) && e.dst_symbol_id == Some(base_work.id))
        .collect();
    assert!(
        base_work_calls.len() >= 2,
        "both super.baseWork() and bare baseWork() must resolve to Base::baseWork; got {}",
        base_work_calls.len()
    );

    // Q3.1, Q3.2, Q3.5, Q3.7 inside Service::execute
    let exec = syms.iter().find(|s| s.qualified_name == "Service::execute").unwrap();
    let ping = syms.iter().find(|s| s.qualified_name == "Helper::ping").unwrap();
    let check_eq = syms.iter().find(|s| s.qualified_name == "IOCase::checkEquals").unwrap();
    let handle_err = syms.iter().find(|s| s.qualified_name == "Helper::handleError").unwrap();
    let helper_ctor_1 = syms
        .iter()
        .find(|s| s.qualified_name == "Helper::Helper" && s.signature.contains("int n"))
        .unwrap();
    let exec_calls: Vec<_> = edges
        .iter()
        .filter(|e| e.kind == EdgeKind::Calls && e.src_symbol_id == Some(exec.id))
        .collect();

    // `localH.ping()`, `createdH.ping()`, `paramHelper.ping()`, `fieldHelper.ping()`, `pair.left.ping()`, `Helper::ping`
    let ping_lines: Vec<_> = exec_calls
        .iter()
        .filter(|e| e.dst_symbol_id == Some(ping.id))
        .map(|e| e.line)
        .collect();
    assert!(
        ping_lines.len() >= 6,
        "expected >= 6 resolved calls/method-refs to Helper::ping; got {} at lines {ping_lines:?}",
        ping_lines.len()
    );
    // `IOCase.SYSTEM.checkEquals(...)` -> `IOCase::checkEquals`
    assert!(
        exec_calls.iter().any(|e| e.dst_symbol_id == Some(check_eq.id)),
        "IOCase.SYSTEM.checkEquals must resolve to IOCase::checkEquals"
    );
    // Call inside anonymous Runnable attributed to `execute` -> `Helper::handleError`
    assert!(
        exec_calls.iter().any(|e| e.dst_symbol_id == Some(handle_err.id)),
        "call inside anonymous Runnable must attribute to enclosing execute -> Helper::handleError"
    );
    // `new Helper(1)` -> 1-arg constructor
    assert!(
        exec_calls.iter().any(|e| e.dst_symbol_id == Some(helper_ctor_1.id)),
        "new Helper(1) must resolve to 1-arg Helper::Helper(int)"
    );
    // `this::start` -> `Service::start`
    assert!(
        exec_calls.iter().any(|e| e.dst_symbol_id == Some(svc_start.id)),
        "this::start method reference must resolve to Service::start"
    );
}

#[test]
fn q3_csharp_receivers_ctors_base_extensions_properties_and_outline() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "src/Models.cs",
        r#"namespace App;

public interface IService {
    void Execute();
}

public enum Status {
    Active,
    Inactive
}

public delegate void NotifyHandler(string msg);

public record Item(string Name, Customer Owner);

public class Customer {
    public void Save() {}
}

public class BaseService {
    public BaseService(int id) {}
    public virtual void Boot() {}
}

public class OrderService : BaseService, IService {
    private readonly Customer _cust = new Customer();
    public Customer Current { get; set; }
    public event NotifyHandler OnChanged;
    public int this[int idx] => idx;
    public static bool operator ==(OrderService a, OrderService b) => true;
    public static bool operator !=(OrderService a, OrderService b) => false;

    public OrderService(int id) : base(id) {}
    public OrderService() : this(1) {}

    public void Execute() {
        base.Boot();
        Current.Save();
        _cust.Save();
    }
}

public static class ServiceExtensions {
    public static void NotifyAll(this IService svc, string msg) {}
}

public class Runner {
    public void Run(OrderService paramSvc, Item item) {
        var s1 = new OrderService(7);
        OrderService s2 = new(9);
        s1.Execute();
        s2.NotifyAll("hello");
        paramSvc.Current.Save();
        item.Owner.Save();
    }
}
"#,
    );

    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let store = GraphStore::open(tmp.path()).unwrap();
    let syms = store.all_symbols().unwrap();
    let edges = store.all_edges().unwrap();

    // Q3.6 C# outline members
    assert!(syms.iter().any(|s| s.name == "Current" && s.kind == SymbolKind::Property));
    assert!(syms.iter().any(|s| s.name == "_cust" && s.kind == SymbolKind::Field));
    assert!(syms.iter().any(|s| s.name == "OnChanged" && s.kind == SymbolKind::Field));
    assert!(syms.iter().any(|s| s.name == "NotifyHandler" && s.kind == SymbolKind::TypeAlias));
    assert!(syms.iter().any(|s| s.name == "Active" && s.kind == SymbolKind::Field));
    assert!(syms.iter().any(|s| s.name == "this[]" && s.kind == SymbolKind::Property));
    assert!(syms.iter().any(|s| s.name == "operator==" && s.kind == SymbolKind::Method));
    assert!(syms.iter().any(|s| s.name == "Owner" && s.qualified_name == "Item::Owner" && s.kind == SymbolKind::Property));

    // Q3.2 `: base(id)` and `: this(1)`
    let base_ctor = syms.iter().find(|s| s.qualified_name == "BaseService::BaseService").unwrap();
    let ord_ctor_1 = syms
        .iter()
        .find(|s| s.qualified_name == "OrderService::OrderService" && s.signature.contains("int id"))
        .unwrap();
    let ord_ctor_0 = syms
        .iter()
        .find(|s| s.qualified_name == "OrderService::OrderService" && s.signature.contains("OrderService()"))
        .unwrap();
    assert!(
        edges.iter().any(|e| e.kind == EdgeKind::Calls && e.src_symbol_id == Some(ord_ctor_1.id) && e.dst_symbol_id == Some(base_ctor.id)),
        ": base(id) must resolve to BaseService::BaseService"
    );
    assert!(
        edges.iter().any(|e| e.kind == EdgeKind::Calls && e.src_symbol_id == Some(ord_ctor_0.id) && e.dst_symbol_id == Some(ord_ctor_1.id)),
        ": this(1) must resolve to 1-arg OrderService::OrderService"
    );

    // Q3.3 `base.Boot()` and Q3.5 capitalized property `Current.Save()` inside `OrderService::Execute`
    let exec = syms.iter().find(|s| s.qualified_name == "OrderService::Execute").unwrap();
    let boot = syms.iter().find(|s| s.qualified_name == "BaseService::Boot").unwrap();
    let save = syms.iter().find(|s| s.qualified_name == "Customer::Save").unwrap();
    assert!(
        edges.iter().any(|e| e.kind == EdgeKind::Calls && e.src_symbol_id == Some(exec.id) && e.dst_symbol_id == Some(boot.id)),
        "base.Boot() must resolve to BaseService::Boot"
    );
    let exec_saves = edges
        .iter()
        .filter(|e| e.kind == EdgeKind::Calls && e.src_symbol_id == Some(exec.id) && e.dst_symbol_id == Some(save.id))
        .count();
    assert!(
        exec_saves >= 2,
        "both Current.Save() (capitalized property!) and _cust.Save() must resolve to Customer::Save; got {exec_saves}"
    );

    // Q3.1, Q3.2, Q3.4 inside Runner::Run
    let run = syms.iter().find(|s| s.qualified_name == "Runner::Run").unwrap();
    let notify_all = syms.iter().find(|s| s.qualified_name == "ServiceExtensions::NotifyAll").unwrap();
    let run_calls: Vec<_> = edges
        .iter()
        .filter(|e| e.kind == EdgeKind::Calls && e.src_symbol_id == Some(run.id))
        .collect();

    // `new OrderService(7)` + implicit `OrderService s2 = new(9)` -> 1-arg constructor
    let ctor_calls = run_calls.iter().filter(|e| e.dst_symbol_id == Some(ord_ctor_1.id)).count();
    assert!(
        ctor_calls >= 2,
        "both `new OrderService(7)` and target-typed `new(9)` must resolve to OrderService(int); got {ctor_calls}"
    );
    // `s1.Execute()` via `var s1 = new OrderService(7)`
    assert!(
        run_calls.iter().any(|e| e.dst_symbol_id == Some(exec.id)),
        "var s1 = new OrderService(7); s1.Execute() must resolve to OrderService::Execute"
    );
    // Q3.4 Extension method `s2.NotifyAll("hello")` via IService interface!
    assert!(
        run_calls.iter().any(|e| e.dst_symbol_id == Some(notify_all.id)),
        "s2.NotifyAll(\"hello\") on OrderService : IService must resolve to ServiceExtensions::NotifyAll"
    );
    // Q3.5 Dotted property chains `paramSvc.Current.Save()` and `item.Owner.Save()`
    let run_saves = run_calls.iter().filter(|e| e.dst_symbol_id == Some(save.id)).count();
    assert!(
        run_saves >= 2,
        "both paramSvc.Current.Save() and item.Owner.Save() must resolve to Customer::Save; got {run_saves}"
    );
}

#[test]
fn java_same_arity_overloads_and_name_guessed_external_receivers() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "src/main/java/org/x/io/IOUtils.java",
        r#"package org.x.io;

public class IOUtils {
    public static long consume(final java.io.InputStream input) { return 0; }
    public static long consume(final java.io.Reader input) { return 1; }
    public static void copy(Object a, Object b) {}
    public static void copy(Object a, String b) {}
    public static void copy(String a, Object b) {}
    public static void copy(String a, String b) {}
}
"#,
    );
    write_file(
        &tmp,
        "src/main/java/org/x/io/FileUtils.java",
        r#"package org.x.io;

public class FileUtils {
    public static void checksum(java.io.InputStream in) {
        IOUtils.consume(in);
        IOUtils.copy(in, in);
        IOUtils.consume(open());
    }

    public static void run(java.util.List<Object> list) {
        list.forEach(cmd -> cmd.assertExitCode(2));
    }
}
"#,
    );
    write_file(
        &tmp,
        "src/main/java/org/x/io/Harness.java",
        r#"package org.x.io;

public class Harness {
    private ProcessBuilder cmd;
    public void assertExitCode(int code) {}
}
"#,
    );
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let store = GraphStore::open(tmp.path()).unwrap();
    let symbols = store.all_symbols().unwrap();
    let edges = store.all_edges().unwrap();
    let files = store.all_files().unwrap();
    let fu = files.iter().find(|f| f.path.ends_with("FileUtils.java")).unwrap().id;
    let at = |line: usize| {
        let mut out: Vec<String> = edges
            .iter()
            .filter(|e| e.kind == EdgeKind::Calls && e.src_file_id == fu && e.line == Some(line))
            .filter_map(|e| symbols.iter().find(|s| Some(s.id) == e.dst_symbol_id))
            .map(|s| format!("{}@{}", s.qualified_name, s.start_line))
            .collect();
        out.sort();
        out
    };
    // The parameter's declared type (`InputStream in`) picks one of two same-arity overloads.
    assert_eq!(at(5), ["IOUtils::consume@4"]);
    // An argument whose type is not shown: both, marked ambiguous.
    assert_eq!(at(7), ["IOUtils::consume@4", "IOUtils::consume@5"]);
    // Four never fan out; an `InputStream` fits only `copy(Object, Object)`.
    assert_eq!(at(6), ["IOUtils::copy@6"]);
    // `cmd` is typed only by a same-named field elsewhere (`ProcessBuilder`, not in the repo):
    // that guess still allows a method name unique in the repo.
    assert_eq!(at(11), ["Harness::assertExitCode@5"]);
}
