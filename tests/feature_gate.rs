use ripgraph::{index_repo, sync_files, model::EdgeKind, store::GraphStore};
use std::fs;
use tempfile::TempDir;

fn fixture(files: &[(&str,&str)]) -> TempDir {
    let dir = TempDir::new().unwrap();
    for (name, body) in files {
        fs::write(dir.path().join(name), body).unwrap();
    }
    dir
}

fn calls(dir: &TempDir) -> Vec<(String,String,String)> {
    let store = GraphStore::open(dir.path()).unwrap();
    let symbols=store.all_symbols().unwrap();
    let get=|id| symbols.iter().find(|s| Some(s.id)==id).unwrap();
    let mut result: Vec<_>=store.all_edges().unwrap().iter().filter(|e| e.kind==EdgeKind::Calls && e.src_symbol_id.is_some() && e.dst_symbol_id.is_some()).map(|e| {
        let dst=get(e.dst_symbol_id);
        (get(e.src_symbol_id).qualified_name.clone(),dst.file_path.clone(),dst.qualified_name.clone())
    }).collect();
    result.sort();
    result
}

#[test]
fn conditional_inline_does_not_hide_external_definition() {
    let dir=fixture(&[
        ("Vector.h","#ifndef NDEBUG\nint Vector_get(int n);\n#else\nstatic inline int Vector_get(int n){return n;}\n#endif\nstatic inline int local(int n){return n;}\n"),
        ("Vector.c","#include \"Vector.h\"\n#ifndef NDEBUG\nint Vector_get(int n){return n;}\n#endif\nint local(int n){return n;}\n"),
        ("client.c","#include \"Vector.h\"\nint read_vector(void){return Vector_get(local(0));}\n"),
    ]);
    index_repo(dir.path(),0,true).unwrap();
    let edges=calls(&dir);
    assert!(edges.iter().any(|(_,p,n)|p=="Vector.c" && n=="Vector_get"),"{edges:?}");
    assert!(!edges.iter().any(|(_,p,n)|p=="Vector.c" && n=="local"));
}

#[test]
fn scoped_sync_preserves_transitive_header_resolution() {
    let dir=fixture(&[
        ("api.h","#include \"impl.h\"\n"),
        ("impl.h","static inline int body(int x){return x;}\n"),
        ("client.c","#include \"api.h\"\nint read_vector(void){return body(0);}\n"),
        ("other.c","int body(int x){return x+1;}\n"),
    ]);
    for n in 0..80 {
        fs::write(dir.path().join(format!("unrelated{n}.c")),format!("int unrelated{n}(void){{return 0;}}\n")).unwrap();
    }
    index_repo(dir.path(),0,true).unwrap();
    fs::write(dir.path().join("client.c"),"#include \"api.h\"\nint fetch_vector(void){return body(0);}\n").unwrap();
    sync_files(dir.path(),&["client.c".into()]).unwrap();
    let after=calls(&dir);
    index_repo(dir.path(),0,true).unwrap();
    assert_eq!(after,calls(&dir));
    assert!(after.iter().any(|(_,p,_)|p=="impl.h"));
}

#[test]
fn forward_results_list_each_overload_and_exclude_inheritance() {
    let dir=fixture(&[
        ("Gate.php","<?php\ninterface GateContract {}\nclass Gate implements GateContract {}\n"),
        ("Builder.cs","class Builder {\n public void AddStrategy(int v) {}\n public void AddStrategy(string v) {}\n public void Run() { AddStrategy(1); }\n}\n"),
    ]);
    index_repo(dir.path(),0,true).unwrap();
    let store=GraphStore::open(dir.path()).unwrap();
    let graph=ripgraph::graph::CodeGraph::build(store.all_files().unwrap(),store.all_symbols().unwrap(),store.all_edges().unwrap());
    assert!(graph.edges.iter().any(|e|e.kind==EdgeKind::Inherits));
    let g=graph.compute_impact("Gate.php:Gate",2).unwrap();
    assert!(g.forward_deps.is_empty() && g.forward_chains.is_empty());
    // Both overloads fit `AddStrategy(1)` by arity: each is listed (the cgbench gate scores the
    // overload the call takes, so one picked by order is a lost callee half the time).
    let r=graph.compute_impact("Builder.cs:Run",1).unwrap();
    assert_eq!(r.forward_deps.len(),2);
    assert_eq!(r.forward_chains.len(),2);
}

#[test]
fn ruby_setter_writes_target_writers_and_reads_target_getters() {
    let dir=fixture(&[("setter.rb",r#"module RuboCop
  class ConfigFinder
    def self.project_root=(value)
      @root = value
    end
    def self.project_root
      @root
    end
  end
end
def clear
  RuboCop::ConfigFinder.project_root = nil
end
def read
  RuboCop::ConfigFinder.project_root
end
"#)]);
    index_repo(dir.path(),0,true).unwrap();
    let edges=calls(&dir);
    for (caller,method) in [("clear","project_root="),("read","project_root")] {
        assert!(edges.iter().any(|(s,_,n)|s==caller && n.ends_with(method)),"{edges:?}");
    }
    assert!(!edges.iter().any(|(s,_,n)|s=="clear" && n.ends_with("project_root")));
}

#[test]
fn js_chain_keeps_domain_methods() {
    let dir=fixture(&[("geometry.js","class Shape {\n clone() {return this;}\n intersect(a) {return this;}\n equals(a) {return true;}\n}\nfunction check(a) {return a.clone().intersect(a).equals(a);}\n")]);
    index_repo(dir.path(),0,true).unwrap();
    let edges=calls(&dir);
    for method in ["clone","intersect","equals"] {
        assert!(edges.iter().any(|(s,_,n)|s=="check" && n.ends_with(method)),"{edges:?}");
    }
}

#[test]
fn php_method_result_uses_return_type_despite_other_create_methods() {
    let dir=fixture(&[
        ("Builder.php","<?php\nnamespace Schema;\nclass Builder { public function create($name) {} }\n"),
        ("migration.php",r#"<?php
use Schema\Builder;
class Migration {
    /** @return \Schema\Builder */
    public function schema() { return new Builder(); }
    public function up() { $this->schema()->create('foo'); }
    public function create($x) {}
}
"#)]);
    index_repo(dir.path(),0,true).unwrap();
    let edges=calls(&dir);
    assert!(edges.iter().any(|(s,_,n)|s=="Migration::up" && n=="Builder::create"),"{edges:?}");
    assert!(!edges.iter().any(|(s,_,n)|s=="Migration::up" && n=="Migration::create"));
}

#[test]
fn generated_ruby_writer_is_callable_even_from_module_scope() {
    let dir=fixture(&[
        ("finder.rb","module App\n class Finder\n  class << self\n   attr_writer :root\n  end\n end\nend\n"),
        ("caller.rb","App::Finder.root = nil\n"),
    ]);
    index_repo(dir.path(),0,true).unwrap();
    let store=GraphStore::open(dir.path()).unwrap();
    let writer=store.all_symbols().unwrap().into_iter().find(|s|s.qualified_name=="App::Finder::root=").unwrap();
    assert!(store.all_edges().unwrap().iter().any(|e|e.kind==EdgeKind::Calls && e.dst_symbol_id==Some(writer.id)));
}

#[test]
fn java_anonymous_methods_have_a_distinct_outline_owner() {
    let dir=fixture(&[("Helpers.java",r#"class Helpers {
    Iterator make() {
        return new Iterator() {
            public boolean hasNext() { return false; }
            public Object next() { return null; }
            public void remove() {}
        };
    }
}"#)]);
    index_repo(dir.path(),0,true).unwrap();
    let json=ripgraph::run_outline(dir.path(),&["Helpers.java".into()],5000,ripgraph::packer::OutputFormat::Json,false).unwrap();
    let v:serde_json::Value=serde_json::from_str(&json).unwrap();
    for method in ["hasNext","next","remove"] {
        let sym=v["files"][0]["symbols"].as_array().unwrap().iter().find(|s|s["name"]==method).unwrap();
        assert_ne!(sym["qualified_name"],format!("Helpers::{method}"));
    }
}

#[test]
fn js_object_functions_survive_outline_variable_extraction() {
    let dir=fixture(&[
        ("geometry.js","const Generator = { generateTopUV: function(geometry) {return geometry;} };\n"),
        ("aaa.js","const Fn = null;\nconst mipmaps = [];\n"),
        ("lib.js","export function Fn(x) { return x; }\nclass Texture { mipmaps() {} }\n"),
    ]);
    index_repo(dir.path(),0,true).unwrap();
    let store=GraphStore::open(dir.path()).unwrap();
    assert!(store.all_symbols().unwrap().iter().any(|s|s.qualified_name=="Generator::generateTopUV"));
    for name in ["Fn","mipmaps"] {
        let f=ripgraph::graph::FindFilter{kind:None,path_prefix:None,name_contains:Some(name),exported_only:false,unused_only:false,min_callers:None,max_callers:None,include_tests:false,limit:1};
        let answer=ripgraph::run_find(dir.path(),&f,ripgraph::packer::OutputFormat::Json,false).unwrap();
        let value:serde_json::Value=serde_json::from_str(&answer).unwrap();
        assert_eq!(value["items"][0]["symbol"]["file_path"],"lib.js");
    }
}

#[test]
fn sql_dead_code_skips_outline_members_like_the_graph() {
    let dir=fixture(&[
        ("Box.java","class Box {\n    private int width;\n    private String label;\n    void unusedHelper() {}\n}\n"),
        ("store.ts","export class Store {\n  count = 0;\n  name: string = \"\";\n  unusedMethod() {}\n}\nconst cache = new Map();\n"),
    ]);
    index_repo(dir.path(),0,true).unwrap();
    let store=GraphStore::open(dir.path()).unwrap();
    assert!(store.all_symbols().unwrap().iter().any(|s|s.kind.is_non_callable_member()));
    let names=|r:&ripgraph::graph::DeadCodeReport| {
        let mut v:Vec<String>=r.unused.iter().chain(r.test_only.iter()).map(|e|e.symbol.qualified_name.clone()).collect();
        v.sort();
        v
    };
    let (sql,_,_,_)=store.compute_dead_code_sql(None,true,None).unwrap();
    let graph=ripgraph::graph::CodeGraph::build(store.all_files().unwrap(),store.all_symbols().unwrap(),store.all_edges().unwrap());
    let mem=graph.find_dead_symbols(None,true,None);
    assert!(sql.unused.iter().all(|e|!e.symbol.kind.is_non_callable_member()),"{:?}",names(&sql));
    assert!(names(&sql).iter().any(|n|n.ends_with("unusedHelper")));
    assert_eq!(names(&sql),names(&mem));
}

#[test]
fn callees_list_every_line_that_calls_one() {
    let dir=fixture(&[("a.go","package a\n\nfunc size() int { return 1 }\nfunc deep() int { return size() }\nfunc run() int {\n\tx := size()\n\ty := deep()\n\treturn x + y + size()\n}\n")]);
    index_repo(dir.path(),0,true).unwrap();
    let store=GraphStore::open(dir.path()).unwrap();
    let graph=ripgraph::graph::CodeGraph::build(store.all_files().unwrap(),store.all_symbols().unwrap(),store.all_edges().unwrap());
    let report=graph.compute_impact("a.go:run",2).unwrap();
    assert_eq!(report.forward_chains,[
        "[hop1] a.go:run:L6 -> a.go:size (L3-3)",
        "[hop1] a.go:run:L7 -> a.go:deep (L4-4)",
        "[hop1] a.go:run:L8 -> a.go:size (L3-3)",
    ]);
    assert_eq!((report.forward_hop1,report.forward_deps.len()),(2,2));
    use ripgraph::packer::{pack_impact_result,OutputFormat};
    let text=pack_impact_result(dir.path(),&report,"none",4000,OutputFormat::Markdown,true,ripgraph::model::ImpactDirection::Callees);
    assert!(text.contains("(2, 2 direct)") && text.contains("a.go:run:L6,8 -> a.go:size"),"{text}");
}

/// `find --include-tests` orders by the callers in tests as well, and without them by the others alone.
#[test]
fn find_orders_by_the_callers_that_it_was_asked_for() {
    let dir=fixture(&[
        ("core.ts","export function core_a() {}\nexport function core_b() {}\n"),
        ("use.ts","import { core_a } from './core';\nexport function one() { core_a(); }\nexport function two() { core_a(); }\n"),
        ("core.test.ts","import { core_b } from './core';\nfunction t1() { core_b(); }\nfunction t2() { core_b(); }\nfunction t3() { core_b(); }\n"),
    ]);
    index_repo(dir.path(),0,true).unwrap();
    for name in [None,Some("core_")] {
        let first=|include_tests| {
            let f=ripgraph::graph::FindFilter{kind:None,path_prefix:None,name_contains:name,exported_only:false,unused_only:false,min_callers:None,max_callers:None,include_tests,limit:1};
            let answer=ripgraph::run_find(dir.path(),&f,ripgraph::packer::OutputFormat::Json,false).unwrap();
            let value:serde_json::Value=serde_json::from_str(&answer).unwrap();
            value["items"][0]["symbol"]["name"].as_str().unwrap().to_string()
        };
        assert_eq!((first(false),first(true)),("core_a".to_string(),"core_b".to_string()));
    }
}
