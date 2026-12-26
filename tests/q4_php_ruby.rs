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
fn q4_php_inheritance_traits_parent_static_new_typed_props_nullsafe_and_outline() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "src/Logger.php",
        r#"<?php
namespace App;

enum Level: string {
    case Info = 'info';
    case Error = 'error';
}

class Logger {
    public function __construct() {}
    public function write(string $msg): void {}
}
"#,
    );
    write_file(
        &tmp,
        "src/Base.php",
        r#"<?php
namespace App;

interface Handler {
    public function handle(): void;
}

trait Loggable {
    public function trace(): void {}
}

class Base {
    public function __construct() {}
    public function boot(): void {}
}
"#,
    );
    write_file(
        &tmp,
        "src/Child.php",
        r#"<?php
namespace App;

use App\Base;
use App\Handler;
use App\Loggable;
use App\Logger;

class InheritedCtor extends Base {}

class Child extends Base implements Handler {
    use Loggable;

    public const VERSION = '1.0';
    private Logger $typedLogger;
    /** @var Logger */
    private $docLogger;

    public function __construct(
        private Logger $promotedLogger,
    ) {
        parent::__construct();
    }

    public static function create(): self {
        return new static(new Logger());
    }

    public function handle(): void {
        parent::boot();
        static::format();
        $this->trace();
        $this->typedLogger->write("a");
        $this->docLogger?->write("b");
        $this->promotedLogger->write("c");
        $localLog = new Logger();
        $localLog->write("d");
        $inh = new InheritedCtor();
    }

    public static function format(): void {}

    public function runWithParam(Logger $paramLog): void {
        $paramLog->write("e");
    }
}
"#,
    );

    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let store = GraphStore::open(tmp.path()).unwrap();
    let syms = store.all_symbols().unwrap();
    let edges = store.all_edges().unwrap();

    // Outline members (non-callable Field)
    assert!(syms.iter().any(|s| s.name == "Info" && s.kind == SymbolKind::Field));
    assert!(syms.iter().any(|s| s.name == "VERSION" && s.kind == SymbolKind::Field));
    assert!(syms.iter().any(|s| s.name == "typedLogger" && s.kind == SymbolKind::Field));
    assert!(syms.iter().any(|s| s.name == "promotedLogger" && s.kind == SymbolKind::Field));

    // Inheritance + interface + trait
    let child_cls = syms.iter().find(|s| s.name == "Child" && s.kind == SymbolKind::Class).unwrap();
    let base_cls = syms.iter().find(|s| s.name == "Base" && s.kind == SymbolKind::Class).unwrap();
    let handler_iface = syms.iter().find(|s| s.name == "Handler" && s.kind == SymbolKind::Interface).unwrap();
    let loggable_trait = syms.iter().find(|s| s.name == "Loggable" && s.kind == SymbolKind::Trait).unwrap();
    assert!(edges.iter().any(|e| e.kind == EdgeKind::Inherits && e.src_symbol_id == Some(child_cls.id) && e.dst_symbol_id == Some(base_cls.id)));
    assert!(edges.iter().any(|e| e.kind == EdgeKind::Inherits && e.src_symbol_id == Some(child_cls.id) && e.dst_symbol_id == Some(handler_iface.id)));
    assert!(edges.iter().any(|e| e.kind == EdgeKind::Inherits && e.src_symbol_id == Some(child_cls.id) && e.dst_symbol_id == Some(loggable_trait.id)));

    // `parent::__construct()` -> `Base::__construct`
    let child_ctor = syms.iter().find(|s| s.qualified_name == "Child::__construct").unwrap();
    let base_ctor = syms.iter().find(|s| s.qualified_name == "Base::__construct").unwrap();
    assert!(
        edges.iter().any(|e| e.kind == EdgeKind::Calls && e.src_symbol_id == Some(child_ctor.id) && e.dst_symbol_id == Some(base_ctor.id)),
        "parent::__construct() must resolve to Base::__construct"
    );

    // `new static(...)` inside `Child::create` -> `Child::__construct`
    let create_fn = syms.iter().find(|s| s.qualified_name == "Child::create").unwrap();
    assert!(
        edges.iter().any(|e| e.kind == EdgeKind::Calls && e.src_symbol_id == Some(create_fn.id) && e.dst_symbol_id == Some(child_ctor.id)),
        "new static(...) must resolve to Child::__construct"
    );

    // Calls inside `Child::handle`
    let handle = syms.iter().find(|s| s.qualified_name == "Child::handle").unwrap();
    let boot = syms.iter().find(|s| s.qualified_name == "Base::boot").unwrap();
    let format = syms.iter().find(|s| s.qualified_name == "Child::format").unwrap();
    let trace = syms.iter().find(|s| s.qualified_name == "Loggable::trace").unwrap();
    let write_m = syms.iter().find(|s| s.qualified_name == "Logger::write").unwrap();
    let logger_ctor = syms.iter().find(|s| s.qualified_name == "Logger::__construct").unwrap();
    let handle_calls: Vec<_> = edges
        .iter()
        .filter(|e| e.kind == EdgeKind::Calls && e.src_symbol_id == Some(handle.id))
        .collect();

    assert!(handle_calls.iter().any(|e| e.dst_symbol_id == Some(boot.id)), "parent::boot() must resolve to Base::boot");
    assert!(handle_calls.iter().any(|e| e.dst_symbol_id == Some(format.id)), "static::format() must resolve to Child::format");
    assert!(handle_calls.iter().any(|e| e.dst_symbol_id == Some(trace.id)), "$this->trace() must resolve to trait Loggable::trace");
    assert!(handle_calls.iter().any(|e| e.dst_symbol_id == Some(logger_ctor.id)), "new Logger() must resolve to Logger::__construct");
    assert!(handle_calls.iter().any(|e| e.dst_symbol_id == Some(base_ctor.id)), "new InheritedCtor() must inherit Base::__construct");

    let write_calls = handle_calls.iter().filter(|e| e.dst_symbol_id == Some(write_m.id)).count();
    assert!(
        write_calls >= 4,
        "expected >= 4 calls to Logger::write (typed prop, @var prop ?->, promoted prop, local new); got {write_calls}"
    );

    // Typed parameter `$paramLog->write("e")`
    let run_param = syms.iter().find(|s| s.qualified_name == "Child::runWithParam").unwrap();
    assert!(
        edges.iter().any(|e| e.kind == EdgeKind::Calls && e.src_symbol_id == Some(run_param.id) && e.dst_symbol_id == Some(write_m.id)),
        "typed param $paramLog->write must resolve to Logger::write"
    );
}

#[test]
fn q4_ruby_bare_calls_reopened_mixins_new_outline_and_rspec_guard() {
    let tmp = TempDir::new().unwrap();
    write_file(
        &tmp,
        "lib/authenticatable.rb",
        r#"module Authenticatable
  def verify_token
    true
  end
end
"#,
    );
    write_file(
        &tmp,
        "lib/base_model.rb",
        r#"class BaseModel
  def initialize(id)
    @id = id
  end

  def touch_record
    true
  end
end
"#,
    );
    write_file(
        &tmp,
        "lib/user_extra.rb",
        r#"class User
  def sync_profile
    true
  end
end
"#,
    );
    write_file(
        &tmp,
        "lib/user.rb",
        r#"require_relative "authenticatable"
require_relative "base_model"
require_relative "user_extra"

Point = Struct.new(:x, :y)
Tag = Data.define(:label)

class User < BaseModel
  include Authenticatable

  MAX_RETRIES = 3
  attr_reader :id
  attr_writer :email
  attr_accessor :role
  def_delegator :@repo, :find_all
  def_delegators :@repo, :save_all, :purge_all

  def context
    "user-context"
  end

  def local_helper
    1
  end

  def process(x)
    y = 2
    local_helper
    sync_profile
    touch_record
    verify_token
    x + y
  end
end

class Runner
  def boot
    u = User.new(7)
    u.process(1)
  end
end
"#,
    );
    write_file(
        &tmp,
        "spec/user_spec.rb",
        r#"require_relative "../lib/user"

RSpec.describe User do
  context "when active" do
    it "reads context on receiver" do
      u = User.new(1)
      u.context
    end
  end
end
"#,
    );

    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let store = GraphStore::open(tmp.path()).unwrap();
    let syms = store.all_symbols().unwrap();
    let edges = store.all_edges().unwrap();

    // Outline members: attr_reader, attr_writer, attr_accessor (x & x=), def_delegator(s), constant, Struct.new, Data.define
    assert!(syms.iter().any(|s| s.qualified_name == "User::MAX_RETRIES" && s.kind == SymbolKind::Field));
    assert!(syms.iter().any(|s| s.qualified_name == "User::id" && s.kind == SymbolKind::Property));
    assert!(syms.iter().any(|s| s.qualified_name == "User::email=" && s.kind == SymbolKind::Property));
    assert!(syms.iter().any(|s| s.qualified_name == "User::role" && s.kind == SymbolKind::Property));
    assert!(syms.iter().any(|s| s.qualified_name == "User::role=" && s.kind == SymbolKind::Property));
    assert!(syms.iter().any(|s| s.qualified_name == "User::find_all" && s.kind == SymbolKind::Property));
    assert!(syms.iter().any(|s| s.qualified_name == "User::save_all" && s.kind == SymbolKind::Property));
    assert!(syms.iter().any(|s| s.name == "Point" && s.kind == SymbolKind::Class));
    assert!(syms.iter().any(|s| s.qualified_name == "Point::x" && s.kind == SymbolKind::Property));
    assert!(syms.iter().any(|s| s.name == "Tag" && s.kind == SymbolKind::Class));
    assert!(syms.iter().any(|s| s.qualified_name == "Tag::label" && s.kind == SymbolKind::Property));

    // Bare-name calls inside `User#process` resolve in self order:
    // (1) own class same file (`local_helper`), (2) reopened class (`sync_profile`),
    // (3) superclass (`touch_record`), (4) include mixin (`verify_token`).
    let process = syms.iter().find(|s| s.qualified_name == "User::process").unwrap();
    let local_helper = syms.iter().find(|s| s.qualified_name == "User::local_helper").unwrap();
    let sync_profile = syms.iter().find(|s| s.qualified_name == "User::sync_profile").unwrap();
    let touch_record = syms.iter().find(|s| s.qualified_name == "BaseModel::touch_record").unwrap();
    let verify_token = syms.iter().find(|s| s.qualified_name == "Authenticatable::verify_token").unwrap();

    let proc_calls: Vec<_> = edges
        .iter()
        .filter(|e| e.kind == EdgeKind::Calls && e.src_symbol_id == Some(process.id))
        .collect();
    assert!(proc_calls.iter().any(|e| e.dst_symbol_id == Some(local_helper.id)), "bare local_helper must resolve to User::local_helper");
    assert!(proc_calls.iter().any(|e| e.dst_symbol_id == Some(sync_profile.id)), "bare sync_profile must resolve to reopened User::sync_profile");
    assert!(proc_calls.iter().any(|e| e.dst_symbol_id == Some(touch_record.id)), "bare touch_record must resolve to superclass BaseModel::touch_record");
    assert!(proc_calls.iter().any(|e| e.dst_symbol_id == Some(verify_token.id)), "bare verify_token must resolve to included mixin Authenticatable::verify_token");

    // `User.new(7)` -> inherits `BaseModel#initialize` + `User` class, and `u.process(1)` resolves via `u = User.new(7)`
    let boot = syms.iter().find(|s| s.qualified_name == "Runner::boot").unwrap();
    let init_m = syms.iter().find(|s| s.qualified_name == "BaseModel::initialize").unwrap();
    assert!(
        edges.iter().any(|e| e.kind == EdgeKind::Calls && e.src_symbol_id == Some(boot.id) && e.dst_symbol_id == Some(init_m.id)),
        "User.new(7) must resolve to inherited BaseModel::initialize"
    );
    assert!(
        edges.iter().any(|e| e.kind == EdgeKind::Calls && e.src_symbol_id == Some(boot.id) && e.dst_symbol_id == Some(process.id)),
        "u = User.new(7); u.process(1) must resolve to User::process"
    );

    // RSpec DSL guard: `context "when active"` on line 4 must NOT link to `User#context`,
    // while `u.context` on line 7 MUST link to `User#context`!
    let user_ctx = syms.iter().find(|s| s.qualified_name == "User::context").unwrap();
    let spec_ctx_lines: Vec<_> = edges
        .iter()
        .filter(|e| e.kind == EdgeKind::Calls && e.dst_symbol_id == Some(user_ctx.id))
        .filter_map(|e| e.line)
        .collect();
    assert!(
        !spec_ctx_lines.contains(&4),
        "RSpec DSL `context \"when active\"` (L4) must NOT link to User::context; got {spec_ctx_lines:?}"
    );
    assert!(
        spec_ctx_lines.contains(&7),
        "explicit receiver `u.context` (L7) MUST link to User::context; got {spec_ctx_lines:?}"
    );
}
