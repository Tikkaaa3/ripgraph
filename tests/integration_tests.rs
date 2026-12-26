use ripgraph::graph::{apply_impact_caps, CodeGraph};
use ripgraph::model::{EdgeKind, ImpactDirection};
use ripgraph::packer::{estimate_tokens, OutputFormat};
use ripgraph::reranker::ClassifierBackend;
use ripgraph::store::GraphStore;
use std::fs;
use tempfile::TempDir;

fn write_test_file(dir: &TempDir, rel: &str, content: &str) {
    let full = dir.path().join(rel);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(full, content).unwrap();
}

#[test]
fn scoped_call_resolution_disambiguates_overloaded_methods() {
    let tmp = TempDir::new().unwrap();

    // Two different classes both define `save()` — classic failure case for naive name-matching graphs
    write_test_file(
        &tmp,
        "src/auth_service.ts",
        r#"
export class AuthService {
    save(userId: string, token: string): boolean {
        return userId.length > 0 && token.length > 0;
    }
}
"#,
    );

    write_test_file(
        &tmp,
        "src/cache_service.ts",
        r#"
export class CacheService {
    save(key: string, value: string): void {
        console.log(key, value);
    }
}
"#,
    );

    write_test_file(
        &tmp,
        "src/login_controller.ts",
        r#"
import { AuthService } from "./auth_service";

export function handleLogin(authSvc: AuthService, userId: string): boolean {
    return authSvc.save(userId, "jwt-token");
}
"#,
    );

    let stats = ripgraph::index_repo(tmp.path(), 50, true).unwrap();
    assert_eq!(stats.files_total, 3);

    let store = GraphStore::open(tmp.path()).unwrap();
    let files = store.all_files().unwrap();
    let symbols = store.all_symbols().unwrap();
    let edges = store.all_edges().unwrap();

    let auth_save = symbols
        .iter()
        .find(|s| s.file_path == "src/auth_service.ts" && s.name == "save")
        .expect("AuthService.save must be parsed");
    let cache_save = symbols
        .iter()
        .find(|s| s.file_path == "src/cache_service.ts" && s.name == "save")
        .expect("CacheService.save must be parsed");
    let handle_login = symbols
        .iter()
        .find(|s| s.name == "handleLogin")
        .expect("handleLogin must be parsed");

    let auth_save_id = auth_save.id;
    let cache_save_id = cache_save.id;
    let handle_login_id = handle_login.id;

    let calls_auth = edges.iter().any(|e| {
        e.kind == EdgeKind::Calls
            && e.src_symbol_id == Some(handle_login_id)
            && e.dst_symbol_id == Some(auth_save_id)
    });
    let calls_cache = edges.iter().any(|e| {
        e.kind == EdgeKind::Calls
            && e.src_symbol_id == Some(handle_login_id)
            && e.dst_symbol_id == Some(cache_save_id)
    });

    assert!(calls_auth, "handleLogin MUST resolve authSvc.save() -> AuthService::save");
    assert!(
        !calls_cache,
        "handleLogin MUST NOT falsely link authSvc.save() -> CacheService::save"
    );

    // Also verify Hop-1 impact of AuthService.save finds handleLogin cleanly
    let graph = CodeGraph::build(files, symbols, edges);
    let report = graph.compute_impact("AuthService.save", 2).unwrap();
    assert_eq!(report.target.id, auth_save_id);
    assert!(
        report
            .hop1_callers
            .iter()
            .any(|c| c.file_path == "src/login_controller.ts"),
        "Hop-1 impact of AuthService.save should include src/login_controller.ts"
    );
}

#[test]
fn adaptive_hops_and_route_coupling_and_hub_truncation() {
    let tmp = TempDir::new().unwrap();

    write_test_file(
        &tmp,
        "src/core.py",
        r#"
def calculate_tax(amount: float) -> float:
    return amount * 0.18
"#,
    );

    write_test_file(
        &tmp,
        "src/checkout.py",
        r#"
from src.core import calculate_tax

ROUTE = "/api/v1/billing/checkout"

def process_checkout(total: float) -> float:
    tax = calculate_tax(total)
    return total + tax
"#,
    );

    write_test_file(
        &tmp,
        "src/api_handler.py",
        r#"
from src.checkout import process_checkout

def post_order(total: float) -> float:
    return process_checkout(total)
"#,
    );

    write_test_file(
        &tmp,
        "src/cli_entry.py",
        r#"
from src.api_handler import post_order

def main_cli():
    return post_order(100.0)
"#,
    );

    write_test_file(
        &tmp,
        "src/frontend_client.ts",
        r#"
export async function submitCart() {
    return fetch("/api/v1/billing/checkout", { method: "POST" });
}
"#,
    );

    write_test_file(
        &tmp,
        "tests/test_core.py",
        r#"
from src.core import calculate_tax

def test_tax_math():
    assert calculate_tax(100.0) == 18.0
"#,
    );

    ripgraph::index_repo(tmp.path(), 50, true).unwrap();
    let store = GraphStore::open(tmp.path()).unwrap();
    let files = store.all_files().unwrap();
    let symbols = store.all_symbols().unwrap();
    let edges = store.all_edges().unwrap();

    // Verify dynamic route literal linked checkout.py <-> frontend_client.ts
    assert!(
        edges.iter().any(|e| e.kind == EdgeKind::RouteLink),
        "Shared '/api/v1/billing/checkout' literal should create a RouteLink edge"
    );

    let graph = CodeGraph::build(files, symbols, edges);
    let mut report = graph.compute_impact("calculate_tax", 2).unwrap();

    // Hop 1: process_checkout; Hop 2: post_order; Hop 3+: main_cli counted in deeper_count!
    assert!(
        report
            .hop1_callers
            .iter()
            .any(|c| c.symbol.as_ref().map(|s| s.name.as_str()) == Some("process_checkout")),
        "Hop 1 must include process_checkout"
    );
    assert!(
        report
            .hop2_callers
            .iter()
            .any(|c| c.symbol.as_ref().map(|s| s.name.as_str()) == Some("post_order")),
        "Hop 2 must include post_order"
    );
    assert!(
        report.deeper_count >= 1,
        "Hop 3+ (main_cli) must be counted in deeper_count, got {}",
        report.deeper_count
    );
    assert!(
        report.tests.iter().any(|t| t.file_path == "tests/test_core.py"),
        "Test file tests/test_core.py must appear in report.tests"
    );

    // Test hub truncation bookkeeping
    apply_impact_caps(&mut report, 0, 0);
    assert!(report.hop1_truncated >= 1);
}

#[test]
fn token_budget_is_strictly_enforced_and_incremental_sync_is_selective() {
    let tmp = TempDir::new().unwrap();

    for i in 0..8 {
        let mut body = String::new();
        for j in 0..25 {
            body.push_str(&format!("    let val_{} = x + {};\n", j, j));
        }
        write_test_file(
            &tmp,
            &format!("src/mod_{}.rs", i),
            &format!(
                "pub fn compute_invoice_{}(x: i64) -> i64 {{\n{}    x\n}}\n",
                i, body
            ),
        );
    }

    let first = ripgraph::index_repo(tmp.path(), 50, true).unwrap();
    assert_eq!(first.files_parsed, 8);

    // Second index with zero changes must parse 0 files
    let second = ripgraph::index_repo(tmp.path(), 50, false).unwrap();
    assert_eq!(second.files_parsed, 0);

    // Sync a single modified file must parse only 1 file
    write_test_file(
        &tmp,
        "src/mod_0.rs",
        "pub fn compute_invoice_0(x: i64) -> i64 {\n    x * 42\n}\n",
    );
    let synced = ripgraph::sync_files(tmp.path(), &["src/mod_0.rs".to_string()]).unwrap();
    assert_eq!(synced.files_parsed, 1);

    // Hard token budget enforcement on query and map
    let q_out = ripgraph::run_query(
        tmp.path(),
        "compute_invoice",
        900,
        2,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    let q_toks = estimate_tokens(&q_out);
    assert!(
        q_toks <= 980,
        "Query pack must respect hard token budget (~900), got {} tokens",
        q_toks
    );
    assert!(q_out.contains("<context_pack"));
    assert!(q_out.contains("x * 42"));

    let m_out = ripgraph::run_map(tmp.path(), None, 600, OutputFormat::Xml, false).unwrap();
    let m_toks = estimate_tokens(&m_out);
    assert!(
        m_toks <= 660,
        "Repo map must respect hard token budget (~600), got {} tokens",
        m_toks
    );
    assert!(m_out.contains("<repo_map"));
}

#[test]
fn chained_constructor_and_all_caller_files_summary_work() {
    let tmp = TempDir::new().unwrap();

    write_test_file(
        &tmp,
        "src/account.rs",
        r#"
pub struct Account;
impl Account {
    pub fn open(_path: &str) -> Result<Self, String> { Ok(Account) }
    pub fn submit_item(&self, idx: usize) -> usize { idx }
}
"#,
    );

    write_test_file(
        &tmp,
        "src/cli.rs",
        r#"
use crate::account::Account;
pub fn run_cli() -> Result<usize, String> {
    Ok(Account::open("home")?.submit_item(0))
}
"#,
    );

    write_test_file(
        &tmp,
        "tests/account_test.rs",
        r#"
use crate::account::Account;
#[test]
fn test_submit() {
    let _ = Account::open("tmp").unwrap().submit_item(1);
}
"#,
    );

    ripgraph::index_repo(tmp.path(), 50, true).unwrap();
    let out = ripgraph::run_impact(
        tmp.path(),
        "Account::submit_item",
        None,
        2,
        1,
        3000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();

    assert!(
        out.contains("<all_caller_files"),
        "Impact output must contain <all_caller_files> summary:\n{}",
        out
    );
    assert!(
        out.contains("src/cli.rs") && out.contains("run_cli") && out.contains("L4"),
        "Chained Account::open(...)?.submit_item(0) must resolve to src/cli.rs run_cli L4:\n{}",
        out
    );
    assert!(
        out.contains("tests/account_test.rs [test]") && out.contains("test_submit") && out.contains("L5"),
        "Test caller must appear in <all_caller_files> grouped by enclosing fn even when hub_cap=1:\n{}",
        out
    );
}

#[test]
fn v03_rust_macro_calls_ts_ipc_related_types_and_batch_slice() {
    let tmp = TempDir::new().unwrap();

    write_test_file(
        &tmp,
        "src/error.rs",
        r#"
pub enum AuthError {
    InvalidStatus,
    FreshnessRejected,
}
"#,
    );

    write_test_file(
        &tmp,
        "src/auth.rs",
        r#"
use crate::error::AuthError;

pub struct Authority;
impl Authority {
    pub fn from_active(ok: bool) -> Result<Self, AuthError> {
        if !ok { return Err(AuthError::InvalidStatus); }
        Ok(Authority)
    }
}
"#,
    );

    write_test_file(
        &tmp,
        "tests/auth_macro_test.rs",
        r#"
use crate::auth::Authority;

#[test]
fn rejects_inactive() {
    assert!(
        Authority::from_active(false)
            .is_err()
    );
}
"#,
    );

    write_test_file(
        &tmp,
        "apps/desktop/src/api.ts",
        r#"
export const api = {
    submitItem: (index: number) => invoke<string>("submit_item", { index }),
};
"#,
    );

    write_test_file(
        &tmp,
        "apps/desktop/src-tauri/src/lib.rs",
        r#"
pub fn submit_item(index: usize) -> usize {
    index
}
"#,
    );

    ripgraph::index_repo(tmp.path(), 50, true).unwrap();

    // 1. Macro call inside `assert!(...)` + `<related_types>` enum `AuthError`
    let imp = ripgraph::run_impact(
        tmp.path(),
        "Authority::from_active",
        None,
        3,
        10,
        3000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp.contains("tests/auth_macro_test.rs [test]") && imp.contains("rejects_inactive") && imp.contains("L7"),
        "Rust macro call inside assert!(...) must be detected at exact line L7:\n{}",
        imp
    );
    assert!(
        imp.contains("<related_types>") && imp.contains("FreshnessRejected"),
        "Signature return error enum AuthError must appear in <related_types>:\n{}",
        imp
    );

    // 2. TS object-property arrow `api::submitItem` -> Tauri `invoke("submit_item")` -> `src-tauri/src/lib.rs:submit_item`
    let ipc_imp = ripgraph::run_impact(
        tmp.path(),
        "submit_item",
        None,
        3,
        10,
        3000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        ipc_imp.contains("apps/desktop/src/api.ts") && ipc_imp.contains("submitItem"),
        "Tauri IPC invoke('submit_item') inside api object arrow fn must link to submit_item:\n{}",
        ipc_imp
    );

    // 3. Batch `slice` with `file:line` enclosing-function auto-expansion + symbol name
    let sl = ripgraph::run_slice(
        tmp.path(),
        &[
            "AuthError".to_string(),
            "src/auth.rs:7".to_string(),
        ],
        2000,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(sl.contains("<slice_pack") && sl.contains("FreshnessRejected") && sl.contains("Authority::from_active"), "Slice pack failed:\n{}", sl);
}

#[test]
fn v04_per_fn_bindings_struct_fields_inline_cfg_test_idf_and_coverage() {
    let tmp = TempDir::new().unwrap();

    write_test_file(
        &tmp,
        "src/record.rs",
        r#"
pub struct ItemRecord {
    pub active: bool,
}
impl ItemRecord {
    pub fn fields(&self) -> bool { self.active }
}
pub struct RequestPayload {
    pub item_record: ItemRecord,
}
"#,
    );

    write_test_file(
        &tmp,
        "src/handler.rs",
        r#"
use crate::record::{ItemRecord, RequestPayload};

pub fn check_authority(record: &ItemRecord) -> bool {
    record.fields()
}

pub fn check_payload(req: &RequestPayload) -> bool {
    req.item_record.fields()
}

// Reuses parameter name `record` with a DIFFERENT type — must NOT clobber `check_authority`!
pub fn decode_raw(record: &[u8]) -> usize {
    record.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inline_unit_test_uses_fields() {
        let r = ItemRecord { active: true };
        let _ = r.fields();
    }
}
"#,
    );

    write_test_file(
        &tmp,
        "src/replay.rs",
        r#"
pub fn service_route_a() {}
pub fn service_route_b() {}
pub fn service_route_c() {}
pub fn service_route_d() {}
pub fn resolve_idempotency_window() -> u64 {
    let window = 86400;
    let replay_guard = window + 1;
    let _ = replay_guard;
    let _ = window;
    let _ = replay_guard;
    let _ = window;
    let _ = replay_guard;
    window
}
"#,
    );

    ripgraph::index_repo(tmp.path(), 50, true).unwrap();

    let imp = ripgraph::run_impact(
        tmp.path(),
        "ItemRecord::fields",
        None,
        2,
        10,
        3000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();

    // 1. Per-function binding survived later `record: &[u8]` parameter!
    assert!(
        imp.contains("check_authority") && imp.contains("L5"),
        "Per-fn binding `record: &ItemRecord` must NOT be clobbered by later `record: &[u8]`:\n{}",
        imp
    );
    // 2. Struct-field member resolution (`req.item_record.fields()`) resolved!
    assert!(
        imp.contains("check_payload") && imp.contains("L9"),
        "Struct-field receiver `req.item_record.fields()` must resolve:\n{}",
        imp
    );
    // 3. Inline `#[cfg(test)] mod tests` separated as `[test]`, NOT production!
    assert!(
        imp.contains("src/handler.rs [test]") && imp.contains("inline_unit_test_uses_fields"),
        "Inline #[cfg(test)] mod tests must be tagged [test]:\n{}",
        imp
    );
    // 4. Deterministic coverage="exact" since all calls to `fields` resolved!
    assert!(
        imp.contains("coverage=\"exact\""),
        "Expected coverage=\"exact\" when all calls resolve:\n{}",
        imp
    );

    // 5. IDF weighting ranks rare domain function `resolve_idempotency_window` ahead of common `service_route_*`
    let q = ripgraph::run_query(
        tmp.path(),
        "how does the service enforce idempotency replay window",
        2000,
        2,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    let idx_idem = q.find("resolve_idempotency_window").expect("IDF must surface resolve_idempotency_window");
    if let Some(idx_route) = q.find("service_route_a") {
        assert!(
            idx_idem < idx_route,
            "Rare-term IDF match resolve_idempotency_window must outrank common service_route_a:\n{}",
            q
        );
    }
}

#[test]
fn v041_typescript_ctor_props_barrels_constants_and_test_blocks() {
    let tmp = TempDir::new().unwrap();

    // Monorepo workspace package `@acme/common` with nested barrel re-exports + exported const
    write_test_file(
        &tmp,
        "packages/common/package.json",
        r#"{ "name": "@acme/common", "version": "1.0.0" }"#,
    );
    write_test_file(
        &tmp,
        "packages/common/index.ts",
        r#"export * from './constants';
export * from './interceptors';
"#,
    );
    write_test_file(
        &tmp,
        "packages/common/constants.ts",
        r#"export const STATIC_CONTEXT = { id: 1 };
export const FORBIDDEN_MESSAGE = 'Forbidden resource';
"#,
    );
    write_test_file(
        &tmp,
        "packages/common/interceptors/index.ts",
        r#"export * from './interceptors-consumer';
"#,
    );
    write_test_file(
        &tmp,
        "packages/common/interceptors/interceptors-consumer.ts",
        r#"export class InterceptorsConsumer {
  public async intercept(callback: (...args: unknown[]) => unknown): Promise<unknown> {
    return callback();
  }
}
"#,
    );

    // Core package consuming `@acme/common` through barrel + TS constructor parameter property + DI class
    write_test_file(
        &tmp,
        "packages/core/application-config.ts",
        r#"export class ApplicationConfig {
  private timeoutMs = 0;
  public getTimeout(): number { return this.timeoutMs; }
}
"#,
    );
    write_test_file(
        &tmp,
        "packages/core/router-context.ts",
        r#"import { InterceptorsConsumer, STATIC_CONTEXT } from '@acme/common';
import { ApplicationConfig } from './application-config';
import * as path from 'node:path';

export class RouterContext {
  constructor(
    private readonly interceptorsConsumer: InterceptorsConsumer,
    private readonly applicationConfig: ApplicationConfig,
  ) {}

  public listen(port: number): void;
  public listen(port: number, host: string): void;
  public listen(port: number, host?: string): void {
    void path;
    void STATIC_CONTEXT;
    void this.applicationConfig.getTimeout();
    void this.interceptorsConsumer.intercept(() => port + (host ? 1 : 0));
  }
}
"#,
    );

    // Competing fixture `intercept` inside integration/ (must be treated as is_test = true!)
    write_test_file(
        &tmp,
        "integration/sample-interceptor.ts",
        r#"export class SampleInterceptor {
  public intercept() { return 42; }
}
"#,
    );

    // Jest/Vitest .spec.ts file using describe/it blocks and node:path
    write_test_file(
        &tmp,
        "packages/core/router-context.spec.ts",
        r#"import { InterceptorsConsumer } from '@acme/common';
import * as path from 'node:path';

describe('RouterContext', () => {
  it('calls intercept cleanly', async () => {
    void path;
    const consumer = new InterceptorsConsumer();
    await consumer.intercept(() => 1);
  });
});
"#,
    );

    ripgraph::index_repo(tmp.path(), 50, true).unwrap();

    // 1. Constructor parameter property resolves `this.interceptorsConsumer.intercept(...)` even with competing `SampleInterceptor::intercept`!
    let imp = ripgraph::run_impact(
        tmp.path(),
        "InterceptorsConsumer::intercept",
        None,
        2,
        10,
        3000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp.contains("packages/core/router-context.ts") && imp.contains("RouterContext::listen"),
        "TS constructor parameter property must resolve this.interceptorsConsumer.intercept:\n{}",
        imp
    );
    // 2. Jest/Vitest describe/it block appears cleanly instead of `<module>`!
    assert!(
        imp.contains("describe:RouterContext::it(\"calls intercept cleanly\")"),
        "Jest/Vitest describe/it block must name test caller instead of <module>:\n{}",
        imp
    );

    // 3. Exported TS constant `STATIC_CONTEXT` is extracted and resolvable!
    let imp_const = ripgraph::run_impact(
        tmp.path(),
        "STATIC_CONTEXT",
        None,
        2,
        10,
        2000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_const.contains("packages/common/constants.ts:STATIC_CONTEXT")
            && imp_const.contains("packages/core/router-context.ts"),
        "Exported TS const STATIC_CONTEXT must be extracted and linked through barrel re-exports:\n{}",
        imp_const
    );

    // 4. TS DI class `ApplicationConfig` reports prod_hop1="1" (not 0!) for importing consumers
    let imp_cls = ripgraph::run_impact(
        tmp.path(),
        "ApplicationConfig",
        None,
        2,
        10,
        2000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_cls.contains("prod_hop1=\"1\"") && imp_cls.contains("packages/core/router-context.ts"),
        "TS DI class impact must surface prod importing consumers:\n{}",
        imp_cls
    );
}

#[test]
fn v050_fts5_body_search_porter_stemming_and_file_diversity() {
    let tmp = TempDir::new().unwrap();

    // Method whose name/signature does NOT mention "circular" or "transient",
    // only its BODY throws `CircularDependencyException` and checks `Scope.TRANSIENT`!
    write_test_file(
        &tmp,
        "packages/core/injector.ts",
        r#"export class Injector {
  public resolveParam(token: unknown, scope: string) {
    if (!token) {
      throw new CircularDependencyException('unresolvable provider');
    }
    if (scope === Scope.TRANSIENT) {
      return createTransientCopy();
    }
    return token;
  }
}
"#,
    );

    // Three methods in the same file matching "forward" — diversity cap must allow <=2 full slices from this file
    write_test_file(
        &tmp,
        "packages/core/scanner.ts",
        r#"export class Scanner {
  public forwardStepOne(ref: any) { return ref.forwardRef(); }
  public forwardStepTwo(ref: any) { return ref.forwardRef(); }
  public forwardStepThree(ref: any) { return ref.forwardRef(); }
}
"#,
    );

    write_test_file(
        &tmp,
        "packages/core/exceptions.ts",
        r#"export class CircularDependencyException extends Error {
  constructor(context: string) {
    super(`A circular dependency has been detected inside ${context}`);
  }
}
"#,
    );

    ripgraph::index_repo(tmp.path(), 50, true).unwrap();

    let q = ripgraph::run_query(
        tmp.path(),
        "how are circular dependencies and transient providers handled with forward references",
        2500,
        2,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();

    // 1. FTS5 body search must surface `Injector::resolveParam` even though its name lacks "circular"/"transient"!
    assert!(
        q.contains("Injector::resolveParam"),
        "FTS5 body search must surface Injector::resolveParam via body tokens:\n{}",
        q
    );
    // 2. Porter stemming matches "circular dependencies" -> `CircularDependencyException`
    assert!(
        q.contains("CircularDependencyException"),
        "FTS5 Porter stemming must surface CircularDependencyException:\n{}",
        q
    );
    // 3. Per-file diversity cap ensures <= 2 `<symbol path="packages/core/scanner.ts"` blocks!
    let scanner_full_blocks = q.matches("<symbol path=\"packages/core/scanner.ts\"").count();
    assert!(
        scanner_full_blocks <= 2,
        "Per-file diversity cap must emit <=2 full blocks from scanner.ts, got {}:\n{}",
        scanner_full_blocks,
        q
    );
}

#[test]
fn v060_python_inheritance_barrels_submodules_singletons_and_test_isolation() {
    let tmp = TempDir::new().unwrap();

    write_test_file(
        &tmp,
        "myfw/handlers/base.py",
        r#"class BaseHandler:
    def load_middleware(self):
        return []

    def setup(self):
        return True
"#,
    );

    write_test_file(
        &tmp,
        "myfw/handlers/wsgi.py",
        r#"from myfw.handlers.base import BaseHandler

class UnrelatedSibling:
    def load_middleware(self):
        return "wrong"

class WSGIHandler(BaseHandler):
    def __init__(self):
        super().setup()
        self.load_middleware()
"#,
    );

    write_test_file(
        &tmp,
        "myfw/db/__init__.py",
        r#"from myfw.db.utils import CustomDbError
from myfw.db.registry import apps
"#,
    );

    write_test_file(
        &tmp,
        "myfw/db/utils.py",
        r#"class CustomDbError(Exception):
    pass
"#,
    );

    write_test_file(
        &tmp,
        "myfw/db/registry.py",
        r#"class Apps:
    def get_model(self, name):
        return name

apps = Apps()
"#,
    );

    write_test_file(
        &tmp,
        "myfw/db/transaction.py",
        r#"def atomic(using=None):
    return using
"#,
    );

    write_test_file(
        &tmp,
        "myfw/views.py",
        r#"from myfw.db import transaction, CustomDbError, apps

def run_view(buf):
    buf.seek(0)
    apps.get_model("User")
    return transaction.atomic("default")
"#,
    );

    write_test_file(
        &tmp,
        "tests/test_buf.py",
        r#"class MockFile:
    def seek(self, pos):
        return pos
"#,
    );

    ripgraph::index_repo(tmp.path(), 50, true).unwrap();
    let store = GraphStore::open(tmp.path()).unwrap();
    let symbols = store.all_symbols().unwrap();
    let edges = store.all_edges().unwrap();

    let sym_id = |path: &str, qname: &str| {
        symbols
            .iter()
            .find(|s| s.file_path == path && s.qualified_name == qname)
            .unwrap_or_else(|| panic!("missing symbol {}::{}", path, qname))
            .id
    };

    let wsgi_init = sym_id("myfw/handlers/wsgi.py", "WSGIHandler::__init__");
    let base_lm = sym_id("myfw/handlers/base.py", "BaseHandler::load_middleware");
    let base_setup = sym_id("myfw/handlers/base.py", "BaseHandler::setup");
    let sibling_lm = sym_id("myfw/handlers/wsgi.py", "UnrelatedSibling::load_middleware");
    let run_view = sym_id("myfw/views.py", "run_view");
    let apps_get_model = sym_id("myfw/db/registry.py", "Apps::get_model");
    let tx_atomic = sym_id("myfw/db/transaction.py", "atomic");
    let custom_err = sym_id("myfw/db/utils.py", "CustomDbError");
    let mock_seek = sym_id("tests/test_buf.py", "MockFile::seek");

    // 1. Inherited self.load_middleware() and super().setup() resolve to BaseHandler, NOT UnrelatedSibling!
    assert!(
        edges.iter().any(|e| e.kind == EdgeKind::Calls && e.src_symbol_id == Some(wsgi_init) && e.dst_symbol_id == Some(base_lm)),
        "WSGIHandler::__init__ self.load_middleware() must resolve to BaseHandler::load_middleware"
    );
    assert!(
        edges.iter().any(|e| e.kind == EdgeKind::Calls && e.src_symbol_id == Some(wsgi_init) && e.dst_symbol_id == Some(base_setup)),
        "WSGIHandler::__init__ super().setup() must resolve to BaseHandler::setup"
    );
    assert!(
        !edges.iter().any(|e| e.kind == EdgeKind::Calls && e.src_symbol_id == Some(wsgi_init) && e.dst_symbol_id == Some(sibling_lm)),
        "WSGIHandler::__init__ must NOT cross-wire to UnrelatedSibling::load_middleware"
    );

    // 2. Python submodule import `from myfw.db import transaction` -> `transaction.atomic()`
    assert!(
        edges.iter().any(|e| e.kind == EdgeKind::Calls && e.src_symbol_id == Some(run_view) && e.dst_symbol_id == Some(tx_atomic)),
        "from myfw.db import transaction; transaction.atomic() must resolve to myfw/db/transaction.py:atomic"
    );

    // 3. Python __init__.py barrel re-export `from myfw.db import CustomDbError`
    assert!(
        edges.iter().any(|e| e.kind == EdgeKind::Imports && e.dst_symbol_id == Some(custom_err)),
        "from myfw.db import CustomDbError must link through __init__.py barrel to myfw/db/utils.py:CustomDbError"
    );

    // 4. Python module-level singleton `apps = Apps()` -> `apps.get_model()`
    assert!(
        edges.iter().any(|e| e.kind == EdgeKind::Calls && e.src_symbol_id == Some(run_view) && e.dst_symbol_id == Some(apps_get_model)),
        "from myfw.db import apps; apps.get_model() must resolve to Apps::get_model"
    );

    // 5. Production code must NEVER fall back to test fixture MockFile::seek via unique_global
    assert!(
        !edges.iter().any(|e| e.kind == EdgeKind::Calls && e.src_symbol_id == Some(run_view) && e.dst_symbol_id == Some(mock_seek)),
        "Production run_view must NOT link to test fixture MockFile::seek"
    );
}

#[test]
fn v060_exact_case_targets_py_skeletons_dot_query_and_hub_compaction() {
    let tmp = TempDir::new().unwrap();

    // Companion function `atomic` + large Python class `Atomic` (>55 lines)
    let mut big_class = String::from(
        "class Atomic:\n    \"\"\"Transaction context manager.\"\"\"\n    def __init__(self, using=None, savepoint=True, durable=False):\n        self.using = using\n        self.savepoint = savepoint\n        self.durable = durable\n",
    );
    for i in 0..25 {
        big_class.push_str(&format!("    def step_{}(self):\n        return {}\n", i, i));
    }
    big_class.push_str("\ndef atomic(using=None, savepoint=True, durable=False):\n    return Atomic(using, savepoint, durable)\n");
    write_test_file(&tmp, "myfw/transaction.py", &big_class);

    write_test_file(
        &tmp,
        "myfw/service_a.py",
        "from myfw.transaction import atomic\ndef save_a():\n    return atomic('default')\n",
    );
    write_test_file(
        &tmp,
        "myfw/service_b.py",
        "from myfw.transaction import atomic\ndef save_b():\n    return atomic('default')\n",
    );
    for i in 0..9 {
        write_test_file(
            &tmp,
            &format!("tests/test_tx_{}.py", i),
            &format!(
                "from myfw.transaction import atomic\ndef test_case_{}():\n    atomic()\n    atomic()\n",
                i
            ),
        );
    }

    ripgraph::index_repo(tmp.path(), 50, true).unwrap();

    // 1. Multi-impact `atomic Atomic` must resolve BOTH `def atomic` AND `class Atomic` (exact-case preference!)
    let multi = ripgraph::run_multi_impact(
        tmp.path(),
        &["atomic".to_string(), "Atomic".to_string()],
        None,
        2,
        10,
        3500,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
        false,
        ImpactDirection::Callers,
    )
    .unwrap();
    assert!(
        multi.contains("target=\"myfw/transaction.py:atomic\"")
            && multi.contains("target=\"myfw/transaction.py:Atomic\""),
        "impact atomic Atomic must resolve both def atomic and class Atomic:\n{}",
        multi
    );

    // 2. Python class skeleton for large `class Atomic` must include `def __init__` and `def step_0` (NOT empty!)
    assert!(
        multi.contains("def __init__") && multi.contains("def step_0"),
        "Large Python class skeleton must list def methods:\n{}",
        multi
    );

    // 3. Hub with 9 test files compacts [test] files and STILL includes `<hop1_callers>` prod snippets!
    assert!(
        multi.contains("<hop1_callers") && multi.contains("save_a") && multi.contains("--include-tests"),
        "Hub impact must compact >6 test files and preserve <hop1_callers> prod snippets:\n{}",
        multi
    );

    // 4. Dot-qualified query `Atomic.step_0` must hit exact symbol AND exclude tests/ from <call_paths>
    let q = ripgraph::run_query(
        tmp.path(),
        "Atomic.step_0",
        2500,
        2,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        q.contains("Atomic::step_0"),
        "Dot-qualified query Atomic.step_0 must surface Atomic::step_0:\n{}",
        q
    );
    if let Some(cp_start) = q.find("<call_paths>") {
        let cp_end = q[cp_start..].find("</call_paths>").unwrap_or(0) + cp_start;
        let cp = &q[cp_start..cp_end];
        assert!(
            !cp.contains("tests/"),
            "Non-test query <call_paths> must not leak tests/ edges:\n{}",
            cp
        );
    }
}

#[test]
fn v061_prod_hop2_ignores_test_fanin_and_task_preranks_hub_callers() {
    let tmp = TempDir::new().unwrap();

    // Target `get_resolver` -> Hop-1 `resolve` -> Hop-2 `is_valid_path` -> Hop-3 `CommonMiddleware::process`
    // Plus 45 test callers of `resolve` that previously pushed `sym_in.len() > 40` and dropped Hop 2 & Hop 3!
    write_test_file(&tmp, "myfw/resolvers.py", "def get_resolver():\n    return None\n");
    write_test_file(
        &tmp,
        "myfw/base.py",
        "from myfw.resolvers import get_resolver\ndef resolve(path):\n    return get_resolver()\ndef is_valid_path(path):\n    return resolve(path)\n",
    );
    write_test_file(
        &tmp,
        "myfw/middleware.py",
        "from myfw.base import is_valid_path\nclass CommonMiddleware:\n    def process(self, path):\n        return is_valid_path(path)\n",
    );
    let mut big_test = String::from("from myfw.base import resolve\n");
    for i in 0..45 {
        big_test.push_str(&format!("def test_resolve_{}():\n    resolve('/p{}')\n", i, i));
    }
    write_test_file(&tmp, "tests/test_resolve_many.py", &big_test);

    ripgraph::index_repo(tmp.path(), 50, true).unwrap();

    let imp = ripgraph::run_impact(
        tmp.path(),
        "get_resolver",
        None,
        3,
        10,
        3500,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp.contains("is_valid_path") && imp.contains("CommonMiddleware::process"),
        "Heavy test fan-in on Hop-1 `resolve` must NOT drop prod Hop-2 (`is_valid_path`) or Hop-3 (`CommonMiddleware::process`):\n{}",
        imp
    );
}

#[test]
fn v070_zero_test_query_diversity_forward_chains_and_file_outlines() {
    let tmp = TempDir::new().unwrap();

    write_test_file(
        &tmp,
        "myfw/handlers/base.py",
        r#"class BaseHandler:
    def _get_response(self, req):
        cb = self.resolve_request(req)
        return cb(req)
    def resolve_request(self, req):
        return get_resolver()
"#,
    );
    write_test_file(
        &tmp,
        "myfw/handlers/wsgi.py",
        r#"from myfw.handlers.base import BaseHandler
class WSGIHandler(BaseHandler):
    def __call__(self, environ):
        return self._get_response(environ)
"#,
    );
    write_test_file(
        &tmp,
        "myfw/resolvers.py",
        "def get_resolver():\n    return None\n",
    );
    // 8 sibling classes all defining `references_model` in one directory
    for i in 0..8 {
        write_test_file(
            &tmp,
            &format!("myfw/migrations/op_{}.py", i),
            &format!("class Op{}:\n    def references_model(self, m):\n        return m\n", i),
        );
    }
    write_test_file(
        &tmp,
        "myfw/registry.py",
        "class Apps:\n    def populate(self):\n        return self.lazy_model_operation()\n    def lazy_model_operation(self):\n        return True\n",
    );
    write_test_file(
        &tmp,
        "tests/test_handlers.py",
        r#"from myfw.handlers.wsgi import WSGIHandler
def test_wsgi_a():
    WSGIHandler()
def test_wsgi_b():
    WSGIHandler()
"#,
    );

    ripgraph::index_repo(tmp.path(), 50, true).unwrap();

    // 1. Non-test query must NOT include tests/test_handlers.py in <related_symbols>
    let q_handlers = ripgraph::run_query(
        tmp.path(),
        "WSGIHandler BaseHandler _get_response",
        2500,
        2,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        !q_handlers.contains("tests/test_handlers.py"),
        "Non-test query must not leak tests/test_handlers.py:\n{}",
        q_handlers
    );

    // 2. Sibling-method diversity prevents `references_model` from flooding full slices
    let q_mig = ripgraph::run_query(
        tmp.path(),
        "lazy model references populate app registry",
        2500,
        2,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    let ref_full_count = q_mig.matches("::references_model\" rel=").count();
    assert!(
        ref_full_count <= 1,
        "Per-name diversity cap must allow <=1 full slice of references_model, got {}:\n{}",
        ref_full_count,
        q_mig
    );

    // 3. `impact --direction callees` traces multi-hop forward call chains (WSGIHandler::__call__ -> _get_response -> resolve_request)
    let fwd = ripgraph::run_multi_impact(
        tmp.path(),
        &["WSGIHandler::__call__".to_string()],
        None,
        3,
        10,
        2500,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
        false,
        ImpactDirection::Callees,
    )
    .unwrap();
    assert!(
        fwd.contains("<forward_call_chains")
            && fwd.contains("BaseHandler::_get_response")
            && fwd.contains("BaseHandler::resolve_request"),
        "--direction callees must trace multi-hop forward pipeline:\n{}",
        fwd
    );

    // 4. `slice --outline` returns compact AST outlines for multiple files in one call
    let out = ripgraph::run_outline(
        tmp.path(),
        &[
            "myfw/handlers/base.py".to_string(),
            "myfw/handlers/wsgi.py".to_string(),
        ],
        2000,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        out.contains("<outline_pack")
            && out.contains("myfw/handlers/base.py")
            && out.contains("def _get_response")
            && out.contains("class WSGIHandler"),
        "run_outline must pack compact AST outlines for multiple files:\n{}",
        out
    );
}

#[test]
fn v072_python_closures_decorators_helper_inlining_and_hop_diversity() {
    let tmp = TempDir::new().unwrap();

    write_test_file(
        &tmp,
        "myfw/resolvers.py",
        r#"import functools

def get_resolver(urlconf=None):
    return _get_cached_resolver(urlconf)

@functools.cache
def _get_cached_resolver(urlconf=None):
    return urlconf or "root"
"#,
    );

    write_test_file(
        &tmp,
        "myfw/exception.py",
        r#"from myfw.resolvers import get_resolver

def convert_exception_to_response(get_response):
    def inner(request):
        return response_for_exception(request)
    return inner

def response_for_exception(request):
    return get_resolver(request)
"#,
    );

    write_test_file(
        &tmp,
        "myfw/urls_base.py",
        r#"from myfw.resolvers import get_resolver

def resolve(path):
    return get_resolver(path)
"#,
    );

    write_test_file(
        &tmp,
        "tests/test_resolvers.py",
        r#"from myfw.resolvers import get_resolver

def test_a():
    get_resolver("a")
    get_resolver("b")
"#,
    );

    ripgraph::index_repo(tmp.path(), 50, true).unwrap();

    let imp = ripgraph::run_impact(
        tmp.path(),
        "get_resolver",
        None,
        3,
        10,
        3500,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();

    // 1. Nested Python closure is qualified as `convert_exception_to_response::inner` in <hop2_callers>!
    assert!(
        imp.contains("convert_exception_to_response::inner"),
        "Nested Python closure must include enclosing fn name:\n{}",
        imp
    );

    // 2. Tiny same-file helper `_get_cached_resolver` is inlined WITH its `@functools.cache` decorator!
    assert!(
        imp.contains("<helper path=\"myfw/resolvers.py\" name=\"_get_cached_resolver\"")
            && imp.contains("@functools.cache"),
        "Same-file tiny helper must be inlined with its decorator:\n{}",
        imp
    );

    // 3. Accurate prod-only truncation (all 2 prod sites shown -> hop1_truncated="0", never inflated by tests!)
    assert!(
        imp.contains("prod_hop1=\"2\" hop1_truncated=\"0\"")
            && imp.contains("all call sites already listed in all_caller_files"),
        "hop1_truncated must reflect prod-only omitted count (0 here), not test callers:\n{}",
        imp
    );
}

#[test]
fn v080_slice_continue_outline_all_files_ts_factories_scoped_unresolved_and_query_budget() {
    let tmp = TempDir::new().unwrap();

    // 1. TS static factory + scoped unresolved_same_name (unrelated .create() must NOT pollute!)
    write_test_file(
        &tmp,
        "packages/core/external-context-creator.ts",
        r#"export class ExternalContextCreator {
  static fromContainer(container: unknown) {
    return new ExternalContextCreator();
  }
  create(fn: unknown) {
    return fn;
  }
}
"#,
    );
    write_test_file(
        &tmp,
        "packages/core/consumer.ts",
        r#"import { ExternalContextCreator } from './external-context-creator';
export function buildHandler(container: unknown) {
  const creator = ExternalContextCreator.fromContainer(container);
  return creator.create(() => 1);
}
"#,
    );
    write_test_file(
        &tmp,
        "packages/unrelated/factory.ts",
        r#"export class OtherFactory {
  create() {
    return {};
  }
}
export function makeObj(proto: any) {
  return proto.create();
}
"#,
    );

    // 2. Small exception classes vs generic RuntimeException base class
    write_test_file(
        &tmp,
        "packages/core/exceptions.ts",
        r#"export class RuntimeException extends Error {
  constructor(msg: string) { super(msg); }
}
export class CircularDependencyException extends RuntimeException {
  constructor(ctx: string) { super(`Circular dependency in ${ctx}`); }
}
export class UnknownDependenciesException extends RuntimeException {
  constructor(ctx: string) { super(`Unknown dependency in ${ctx}`); }
}
export class UndefinedDependencyException extends RuntimeException {
  constructor(ctx: string) { super(`Undefined dependency in ${ctx}`); }
}
export class UndefinedForwardRefException extends RuntimeException {
  constructor(ctx: string) { super(`Undefined forwardRef in ${ctx}`); }
}
"#,
    );

    // 3. Large file to test slice continue (small slice #3 still emitted after large slice #2)
    let mut big = String::from("export function smallTop() { return 1; }\n");
    for i in 0..180 {
        big.push_str(&format!("// padding line {} with lots of extra characters to consume tokens\n", i));
    }
    big.push_str("export function smallBottom() { return 2; }\n");
    write_test_file(&tmp, "packages/core/big.ts", &big);

    ripgraph::index_repo(tmp.path(), 50, true).unwrap();

    // Test A: TS static factory resolves creator.create() AND unrelated proto.create() is NOT in <unresolved_same_name>!
    let imp = ripgraph::run_impact(
        tmp.path(),
        "ExternalContextCreator::create",
        None,
        2,
        10,
        2500,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp.contains("packages/core/consumer.ts") && imp.contains("buildHandler"),
        "TS static factory ExternalContextCreator.fromContainer() must resolve creator.create():\n{}",
        imp
    );
    assert!(
        !imp.contains("packages/unrelated/factory.ts"),
        "Unrelated proto.create() must be filtered from scoped <unresolved_same_name>:\n{}",
        imp
    );

    // Test B: Budget-driven query packs 4+ tiny exception classes and ranks specific ones cleanly!
    let q = ripgraph::run_query(
        tmp.path(),
        "circular dependency unknown undefined forwardRef exception",
        2500,
        2,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    let full_count = q.matches("<symbol path=\"packages/core/exceptions.ts\"").count();
    assert!(
        q.contains("CircularDependencyException")
            && q.contains("UnknownDependenciesException")
            && full_count >= 2,
        "Budget-driven query must surface specific exception classes:\n{}",
        q
    );

    // Test C: `slice` never drops small slice #3 after oversized slice #2 (`continue`, not `break`!)
    let sl = ripgraph::run_slice(
        tmp.path(),
        &[
            "packages/core/big.ts:1-2".to_string(),
            "packages/core/big.ts:3-180".to_string(),
            "packages/core/big.ts:181-183".to_string(),
        ],
        800,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        sl.contains("smallTop") && sl.contains("smallBottom"),
        "pack_slices must not drop small slice #3 after large slice #2:\n{}",
        sl
    );
}

#[test]
fn v081_hop4_entry_points_tiebreak_plural_tests_confidence_gate_and_relevance_floor() {
    let tmp = TempDir::new().unwrap();

    // 1. 4-hop Rust chain + plural `*_tests.rs` file (must be tagged [test], never prod!)
    write_test_file(
        &tmp,
        "src/leaf.rs",
        "pub fn core_op(v: u32) -> u32 { v + 1 }\n",
    );
    write_test_file(
        &tmp,
        "src/h1.rs",
        "use crate::leaf::core_op;\npub fn hop1_fn(v: u32) -> u32 { core_op(v) }\n",
    );
    write_test_file(
        &tmp,
        "src/h2.rs",
        "use crate::h1::hop1_fn;\npub fn hop2_fn(v: u32) -> u32 { hop1_fn(v) }\n",
    );
    write_test_file(
        &tmp,
        "src/h3.rs",
        "use crate::h2::hop2_fn;\npub fn hop3_fn(v: u32) -> u32 { hop2_fn(v) }\n",
    );
    write_test_file(
        &tmp,
        "src/ingress.rs",
        "use crate::h3::hop3_fn;\npub fn entry_hop4(v: u32) -> u32 { hop3_fn(v) }\n",
    );
    write_test_file(
        &tmp,
        "src/two_node_tests.rs",
        "use crate::leaf::core_op;\npub fn verify_two_nodes() -> u32 { core_op(42) }\n",
    );

    // 2. Python exact-name tie-break: alphabetically earlier `a_contrib` vs central `z_core`
    write_test_file(
        &tmp,
        "a_contrib/leaf_handler.py",
        r#"
class LeafHandler:
    async def get_response_async(self, req):
        return req
"#,
    );
    write_test_file(
        &tmp,
        "z_core/base_handler.py",
        r#"
class BaseHandler:
    async def get_response_async(self, req):
        return await self._dispatch(req)

    async def _dispatch(self, req):
        return req
"#,
    );
    write_test_file(
        &tmp,
        "z_core/server.py",
        r#"
from z_core.base_handler import BaseHandler

class AppServer(BaseHandler):
    async def handle(self, req):
        return await self.get_response_async(req)
"#,
    );

    // 3. Query relevance floor + confidence gate fixture (1 strong match + 6 weak noise symbols)
    write_test_file(
        &tmp,
        "src/timeout_policy.rs",
        r#"
pub struct TimeoutCoordinator;
impl TimeoutCoordinator {
    pub fn enforce_deadline_timeout(ms: u64) -> u64 {
        let deadline_timeout = ms;
        deadline_timeout
    }
}
"#,
    );
    for i in 1..=6 {
        write_test_file(
            &tmp,
            &format!("src/noise_{}.rs", i),
            &format!("pub fn unrelated_helper_{i}(x: u64) -> u64 {{ x + {i} }}\n"),
        );
    }

    ripgraph::index_repo(tmp.path(), 50, true).unwrap();

    // Verify Fix 3 (<hop4_entry_points>) + Fix 6 (`*_tests.rs` plural test classification)
    let imp = ripgraph::run_impact(
        tmp.path(),
        "core_op",
        None,
        3,
        10,
        3000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp.contains("<hop4_entry_points count=\"1\">") && imp.contains("src/ingress.rs:entry_hop4"),
        "Compact Hop-4 frontier must emit <hop4_entry_points> with src/ingress.rs:entry_hop4:\n{}",
        imp
    );
    assert!(
        imp.contains("src/two_node_tests.rs [test]"),
        "Plural *_tests.rs file must be tagged [test], not production:\n{}",
        imp
    );
    assert!(
        imp.contains("prod_files=\"1\""),
        "Only src/h1.rs should be counted as a production caller of core_op:\n{}",
        imp
    );

    // Verify Fix 4 (production caller + file importance tie-breaker beats alphabetical path)
    let py_imp = ripgraph::run_impact(
        tmp.path(),
        "get_response_async",
        None,
        2,
        10,
        3000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        py_imp.contains("target path=\"z_core/base_handler.py\"")
            && py_imp.contains("BaseHandler::get_response_async"),
        "Exact-name tie-breaker must pick central z_core/base_handler.py over a_contrib/leaf_handler.py:\n{}",
        py_imp
    );

    // Verify Fix 1 (confidence gate skips Laya on confident/identifier query in Auto mode)
    let q = ripgraph::run_query(
        tmp.path(),
        "TimeoutCoordinator enforce_deadline_timeout",
        3000,
        2,
        ClassifierBackend::Auto,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        q.contains("classifier=\"structural(auto-"),
        "Auto mode must take fast structural confidence path instead of invoking Laya:\n{}",
        q
    );

    // Verify Fix 2 (pack_query_result relevance floor keeps weak <0.35 symbols out of full <symbol> blocks)
    let dummy_sym = |id: i64, name: &str, rel: f64| ripgraph::model::RankedSymbol {
        symbol: ripgraph::model::Symbol {
            id,
            file_id: id,
            file_path: format!("src/noise_{}.rs", id),
            name: name.to_string(),
            qualified_name: name.to_string(),
            kind: ripgraph::model::SymbolKind::Function,
            start_line: 1,
            end_line: 1,
            signature: format!("pub fn {}(x: u64) -> u64", name),
            doc: String::new(),
            exported: true,
            is_test: false,
        },
        structural_score: rel,
        relevance: rel,
        reason: "fts".to_string(),
    };
    let ranked = vec![
        dummy_sym(1, "unrelated_helper_1", 1.0),
        dummy_sym(2, "unrelated_helper_2", 0.65),
        dummy_sym(3, "unrelated_helper_3", 0.40),
        dummy_sym(4, "unrelated_helper_4", 0.20),
    ];
    let packed = ripgraph::packer::pack_query_result(
        tmp.path(),
        "demo",
        "test query",
        "structural",
        &ranked,
        &[],
        3000,
        OutputFormat::Xml,
    );
    assert_eq!(
        packed.matches("<symbol path=").count(),
        2,
        "Relevance floor must emit only the 2 symbols >= 0.50 as full slices and demote rel=0.40/0.20:\n{}",
        packed
    );
    assert!(
        packed.contains("<related_symbols>") && packed.contains("unrelated_helper_3"),
        "Demoted mid-relevance symbol must remain in <related_symbols>:\n{}",
        packed
    );

    // Verify Fix 5 (targeted file-mtime freshness in run_outline picks up live file edits with auto_sync=true)
    std::thread::sleep(std::time::Duration::from_millis(1100));
    write_test_file(
        &tmp,
        "src/leaf.rs",
        "pub fn core_op(v: u32) -> u32 { v + 1 }\npub fn added_fresh_fn() -> u32 { 7 }\n",
    );
    let outline = ripgraph::run_outline(
        tmp.path(),
        &["src/leaf.rs".to_string()],
        2000,
        OutputFormat::Xml,
        true,
    )
    .unwrap();
    assert!(
        outline.contains("added_fresh_fn"),
        "run_outline targeted mtime sync must detect live edits without full re-index:\n{}",
        outline
    );
}

#[test]
fn v082_multi_file_query_diversity_rare_token_coverage_and_coherence_gate() {
    let tmp = TempDir::new().unwrap();

    // One large file with 6 matching functions in `crates/api/src/http.rs`
    write_test_file(
        &tmp,
        "crates/api/src/http.rs",
        r#"
pub fn parse_http_mutation(req: &str) -> bool { !req.is_empty() }
pub fn validate_http_mutation(req: &str) -> bool { parse_http_mutation(req) }
pub fn check_http_signature(req: &str) -> bool { validate_http_mutation(req) }
pub fn extract_http_header(req: &str) -> bool { check_http_signature(req) }
pub fn build_http_signature_base(req: &str) -> bool { extract_http_header(req) }
pub fn verify_http_payload(req: &str) -> bool { build_http_signature_base(req) }
"#,
    );
    // Sibling file in the SAME directory (`crates/api/src/skew.rs`) covering `freshness`
    write_test_file(
        &tmp,
        "crates/api/src/skew.rs",
        r#"
pub const CHALLENGE_FRESHNESS_WINDOW_SECS: u64 = 60;
pub fn check_freshness_window(age: u64) -> bool { age <= CHALLENGE_FRESHNESS_WINDOW_SECS }
"#,
    );
    // Separate subsystem crate (`apps/server/src/storage.rs`) covering `idempotency` + `replay`
    write_test_file(
        &tmp,
        "apps/server/src/storage.rs",
        r#"
pub fn resolve_idempotency_replay(key: &str) -> bool { !key.is_empty() }
"#,
    );
    // Cross-file caller (`apps/server/src/entry.rs`) calling `http.rs`
    write_test_file(
        &tmp,
        "apps/server/src/entry.rs",
        r#"
use crate::http::parse_http_mutation;
pub fn dispatch_incoming(req: &str) -> bool { parse_http_mutation(req) }
"#,
    );

    ripgraph::index_repo(tmp.path(), 50, true).unwrap();

    // 1. Multi-subsystem query must surface BOTH sibling file in same dir (`skew.rs`) AND separate
    //    subsystem (`storage.rs`), instead of letting `http.rs` monopolize all full & related slots!
    let q = ripgraph::run_query(
        tmp.path(),
        "http mutation signature challenge freshness replay idempotency",
        2500,
        2,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        q.contains("crates/api/src/http.rs")
            && q.contains("crates/api/src/skew.rs")
            && q.contains("apps/server/src/storage.rs"),
        "Multi-subsystem query must surface http.rs, sibling skew.rs, and storage.rs on Turn 1:\n{}",
        q
    );
    let http_full = q.matches("<symbol path=\"crates/api/src/http.rs\"").count();
    assert_eq!(
        http_full, 1,
        "When >= 3 distinct high-relevance files exist, one file must take at most 1 full <symbol> slot:\n{}",
        q
    );

    // 2. Cluster-coherence check in rerank_query_candidates: 5 flat candidates in <= 2 files skips Laya
    let make_cand = |id: i64, fid: i64, path: &str, name: &str, sc: f64| ripgraph::model::RankedSymbol {
        symbol: ripgraph::model::Symbol {
            id,
            file_id: fid,
            file_path: path.to_string(),
            name: name.to_string(),
            qualified_name: name.to_string(),
            kind: ripgraph::model::SymbolKind::Function,
            start_line: 1,
            end_line: 5,
            signature: format!("fn {}()", name),
            doc: String::new(),
            exported: true,
            is_test: false,
        },
        structural_score: sc,
        relevance: sc,
        reason: "fts5_bm25".to_string(),
    };
    let mut flat_clustered = vec![
        make_cand(1, 10, "a.ts", "fn_a", 1.00),
        make_cand(2, 10, "a.ts", "fn_b", 0.96),
        make_cand(3, 10, "a.ts", "fn_c", 0.92),
        make_cand(4, 11, "b.ts", "fn_d", 0.89),
        make_cand(5, 11, "b.ts", "fn_e", 0.86),
        make_cand(6, 12, "c.ts", "fn_f", 0.80),
    ];
    let clf = ripgraph::reranker::rerank_query_candidates(
        tmp.path(),
        "request scoped transient provider resolution",
        &mut flat_clustered,
        false,
        ClassifierBackend::Auto,
    );
    assert_eq!(
        clf, "structural(auto-confident)",
        "Top-5 candidates converging on <= 2 files must skip slow CPU Laya in Auto mode"
    );
}

#[test]
fn v083_exact_symbol_multi_per_file_callback_guard_static_penalty_and_getter_chaining() {
    let tmp = TempDir::new().unwrap();

    // 1. Multi-exact-symbol Python file + static JS asset collision + callback parameter shadowing
    write_test_file(
        &tmp,
        "app/registry.py",
        r#"
class Registry:
    def populate(self):
        self.ready = True

    def lazy_operation(self, function, key):
        return function(key)

    def do_pending(self, model):
        return model
"#,
    );
    write_test_file(
        &tmp,
        "app/static/admin/js/prepopulate.js",
        r#"
export function populate(field) { return field; }
"#,
    );
    write_test_file(
        &tmp,
        "app/gis/libgdal.py",
        r#"
def function(name):
    return name
"#,
    );
    write_test_file(
        &tmp,
        "app/other_a.py",
        "def related_helper(x): return x\n",
    );
    write_test_file(
        &tmp,
        "app/other_b.py",
        "class ConfigError(Exception): pass\n",
    );

    // 2. Rust chained getter return-type resolution (`self.record().fields()`, `local_record().fields()`)
    write_test_file(
        &tmp,
        "src/item.rs",
        r#"
pub struct ItemRecord;
impl ItemRecord {
    pub fn fields(&self) -> usize { 1 }
}
pub struct Holder {
    inner: ItemRecord,
}
impl Holder {
    pub fn record(&self) -> &ItemRecord { &self.inner }
    pub fn inspect(&self) -> usize {
        self.record().fields()
    }
}
pub fn local_record() -> Result<ItemRecord, String> {
    Ok(ItemRecord)
}
pub fn use_local() -> Result<usize, String> {
    Ok(local_record()?.fields())
}
"#,
    );

    ripgraph::index_repo(tmp.path(), 50, true).unwrap();

    // Fix #1: Multiple explicitly named exact_symbol hits in the SAME file must ALL pack as full <symbol> blocks
    let q = ripgraph::run_query(
        tmp.path(),
        "Registry.populate lazy_operation do_pending related_helper ConfigError",
        3000,
        2,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    let reg_full = q.matches("<symbol path=\"app/registry.py\"").count();
    assert!(
        reg_full >= 2 && q.contains("Registry::populate") && q.contains("Registry::lazy_operation"),
        "Explicitly named exact_symbol matches in app/registry.py must not be capped to 1 per file:\n{}",
        q
    );

    // Fix #2: Parameter call `function(key)` must NOT create spurious call edge to `app/gis/libgdal.py:function`
    let gdal_imp = ripgraph::run_impact(
        tmp.path(),
        "app/gis/libgdal.py:function",
        None,
        2,
        10,
        2000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        !gdal_imp.contains("lazy_operation"),
        "Generic parameter call `function(key)` must NOT link to unrelated libgdal.py:function:\n{}",
        gdal_imp
    );

    // Fix #3: `impact populate` must pick `app/registry.py:Registry::populate` over `/static/.../prepopulate.js:populate`
    let pop_imp = ripgraph::run_impact(
        tmp.path(),
        "populate",
        None,
        2,
        10,
        2000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        pop_imp.contains("target path=\"app/registry.py\""),
        "impact populate must penalize /static/ JS asset and pick app/registry.py:\n{}",
        pop_imp
    );

    // Fix #4: Rust chained getter return types (`self.record().fields()` and `local_record()?.fields()`) resolve with coverage="exact"
    let rs_imp = ripgraph::run_impact(
        tmp.path(),
        "ItemRecord::fields",
        None,
        2,
        10,
        2500,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        rs_imp.contains("Holder::inspect")
            && rs_imp.contains("use_local")
            && rs_imp.contains("coverage=\"exact\""),
        "Chained getter return types self.record().fields() and local_record()?.fields() must resolve:\n{}",
        rs_imp
    );
}

#[test]
fn v084_ppr_noise_guard_testing_filter_and_cooccurring_exact_tiebreak() {
    let tmp = TempDir::new().unwrap();

    // 1. Exact-name collision: `a_migrations/utils.py:resolve_relation` vs `z_fields/related.py:resolve_relation`
    //    `z_fields/related.py` ALSO defines `lazy_related_operation` (co-occurring query hit -> must win!)
    write_test_file(
        &tmp,
        "a_migrations/utils.py",
        "def resolve_relation(model, app_label=None):\n    return (app_label, model)\n",
    );
    write_test_file(
        &tmp,
        "z_fields/related.py",
        r#"
def resolve_relation(scope_model, model):
    return (scope_model, model)

def lazy_related_operation(fn, model, *related_models):
    return [resolve_relation(model, m) for m in related_models]
"#,
    );

    // 2. TS base exception + `isNil` helper + `packages/testing/` test utility
    write_test_file(
        &tmp,
        "packages/core/runtime.exception.ts",
        "export class RuntimeException extends Error { constructor(msg = '') { super(msg); } }\n",
    );
    write_test_file(
        &tmp,
        "packages/core/circular.exception.ts",
        r#"
import { RuntimeException } from './runtime.exception';
export class CircularDependencyException extends RuntimeException {
  constructor(ctx?: string) { super(`Circular dependency ${ctx}`); }
}
"#,
    );
    write_test_file(
        &tmp,
        "packages/common/shared.utils.ts",
        "export const isNil = (v: unknown): boolean => v === null || v === undefined;\n",
    );
    write_test_file(
        &tmp,
        "packages/testing/testing-injector.ts",
        "export class TestingInjector { lookupCircularDependency() { return null; } }\n",
    );

    ripgraph::index_repo(tmp.path(), 50, true).unwrap();

    // Co-occurring exact tie-break: `z_fields/related.py:resolve_relation` beats `a_migrations/utils.py:resolve_relation`
    let q_py = ripgraph::run_query(
        tmp.path(),
        "lazy_related_operation resolve_relation",
        2500,
        2,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        q_py.contains("<symbol path=\"z_fields/related.py\" lines=\"2-3\" name=\"resolve_relation\""),
        "Co-occurring file z_fields/related.py must win exact-name tie-break for resolve_relation:\n{}",
        q_py
    );

    // PPR noise guard & `/testing/` exclusion on conceptual TS query
    let q_ts = ripgraph::run_query(
        tmp.path(),
        "circular dependency exception undefined dependency",
        2500,
        2,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        !q_ts.contains("packages/testing/testing-injector.ts"),
        "`/testing/` utility package must be excluded from non-test queries:\n{}",
        q_ts
    );
    assert!(
        !q_ts.contains("<symbol path=\"packages/common/shared.utils.ts\""),
        "Tiny generic helper `isNil` must not take a full <symbol> slot:\n{}",
        q_ts
    );
}

#[test]
fn v085_rust_let_return_binding_compact_outline_and_no_empty_hop3() {
    let tmp = TempDir::new().unwrap();

    // 1. Rust `let r = self.record(); r.fields()` + `let r = &req.payload; r.fields()` + depth-2 no empty hop3
    write_test_file(
        &tmp,
        "src/core.rs",
        r#"
pub struct ItemRecord;
impl ItemRecord {
    pub fn fields(&self) -> usize { 1 }
}
pub struct RequestBox {
    pub payload: ItemRecord,
}
pub struct Holder {
    inner: ItemRecord,
}
impl Holder {
    pub fn record(&self) -> &ItemRecord { &self.inner }
    pub fn inspect_let_ret(&self) -> usize {
        let rec = self.record();
        rec.fields()
    }
}
pub fn inspect_let_field(req: &RequestBox) -> usize {
    let rec = &req.payload;
    rec.fields()
}
"#,
    );

    // 2. Three verbose TypeScript files to verify compact `--outline` signature capping
    for i in 1..=3 {
        let mut body = format!("export class Service{i} {{\n");
        for m in 1..=30 {
            body.push_str(&format!(
                "  public async handleLongMethodName{m}<TParam extends Record<string, unknown>, TResult>(firstArg: TParam, secondArg: Map<string, TResult>): Promise<TResult> {{ return null as any; }}\n"
            ));
        }
        body.push_str("}\n");
        write_test_file(&tmp, &format!("src/svc_{i}.ts"), &body);
    }

    ripgraph::index_repo(tmp.path(), 50, true).unwrap();

    // Verify `let rec = self.record(); rec.fields()` and `let rec = &req.payload; rec.fields()` resolve cleanly
    // AND `--depth 2` never emits empty `<hop3_entry_points shown="0"`!
    let imp = ripgraph::run_impact(
        tmp.path(),
        "ItemRecord::fields",
        None,
        2,
        10,
        2500,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp.contains("Holder::inspect_let_ret")
            && imp.contains("inspect_let_field")
            && imp.contains("coverage=\"exact\""),
        "Deferred @ret and @field let-bindings must resolve ItemRecord::fields with coverage=\"exact\":\n{}",
        imp
    );
    assert!(
        !imp.contains("<hop3_entry_points shown=\"0\""),
        "Empty <hop3_entry_points shown=\"0\"> must be suppressed on --depth 2:\n{}",
        imp
    );

    // Verify 3-file verbose TS outline stays compact (< 2500 tokens) and shows all 3 files
    let out = ripgraph::run_outline(
        tmp.path(),
        &[
            "src/svc_1.ts".to_string(),
            "src/svc_2.ts".to_string(),
            "src/svc_3.ts".to_string(),
        ],
        5000,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        out.contains("shown=\"3\" requested=\"3\""),
        "Compact outline must fit all 3 large TS files:\n{}",
        out
    );
    assert!(
        out.len() < 9000,
        "Compact 3-file TS outline must stay lean (<9KB, got {} chars):\n{}",
        out.len(),
        &out[..out.len().min(600)]
    );
}

#[test]
fn v086_go_parity_methods_gomod_packages_same_pkg_embedded_fields_and_sentinels() {
    let tmp = TempDir::new().unwrap();

    write_test_file(&tmp, "go.mod", "module github.com/acme/demo\n\ngo 1.22\n");

    // Package `store` split across TWO sibling `.go` files + exported sentinel error
    write_test_file(
        &tmp,
        "pkg/store/store.go",
        r#"package store

import "errors"

var ErrNotFound = errors.New("not found")

type Store struct{}

func NewStore() *Store {
	return &Store{}
}

func (s *Store) Save(key string) error {
	return validateKey(key)
}
"#,
    );
    write_test_file(
        &tmp,
        "pkg/store/validate.go",
        r#"package store

func validateKey(key string) error {
	if key == "" {
		return ErrNotFound
	}
	return nil
}
"#,
    );

    // Package `server` importing `github.com/acme/demo/pkg/store`, with embedded Base + struct field + short var decls
    write_test_file(
        &tmp,
        "pkg/server/base.go",
        r#"package server

type BaseHandler struct{}

func (b *BaseHandler) LogRequest(path string) {}
"#,
    );
    write_test_file(
        &tmp,
        "pkg/server/server.go",
        r#"package server

import "github.com/acme/demo/pkg/store"

type Server struct {
	*BaseHandler
	db *store.Store
}

func NewServer() (*Server, error) {
	st := store.NewStore()
	return &Server{db: st}, nil
}

func (s *Server) Handle(key string) error {
	s.LogRequest(key)
	return s.db.Save(key)
}
"#,
    );
    write_test_file(
        &tmp,
        "cmd/app/main.go",
        r#"package main

import "github.com/acme/demo/pkg/server"

func run() error {
	srv, _ := server.NewServer()
	return srv.Handle("k1")
}
"#,
    );
    write_test_file(
        &tmp,
        "pkg/server/server_test.go",
        r#"package server

import "testing"

func TestHandle(t *testing.T) {
	s := &Server{}
	_ = s.Handle("test")
}
"#,
    );

    ripgraph::index_repo(tmp.path(), 50, true).unwrap();

    // 1. Go receiver method qualification (`Store::Save`), struct field resolution (`s.db.Save`),
    //    and cross-package go.mod import + same-package sibling `validateKey`
    let imp_save = ripgraph::run_impact(
        tmp.path(),
        "Store::Save",
        None,
        3,
        10,
        3000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_save.contains("pkg/server/server.go")
            && imp_save.contains("Server::Handle")
            && imp_save.contains("cmd/app/main.go")
            && imp_save.contains("coverage=\"exact\""),
        "Go Store::Save must trace s.db.Save (Hop 1) -> cmd/app/main.go:run (Hop 2) with coverage=\"exact\":\n{}",
        imp_save
    );

    // 2. Go same-package cross-file call (`store.go:Store::Save` -> `validate.go:validateKey`)
    let imp_val = ripgraph::run_impact(
        tmp.path(),
        "validateKey",
        None,
        2,
        10,
        2500,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_val.contains("pkg/store/store.go") && imp_val.contains("Store::Save"),
        "Go same-package sibling call Save -> validateKey must resolve:\n{}",
        imp_val
    );

    // 3. Go embedded struct method inheritance (`s.LogRequest(key)` -> `BaseHandler::LogRequest`)
    let imp_base = ripgraph::run_impact(
        tmp.path(),
        "BaseHandler::LogRequest",
        None,
        2,
        10,
        2500,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_base.contains("pkg/server/server.go") && imp_base.contains("Server::Handle"),
        "Go embedded struct call s.LogRequest must resolve to BaseHandler::LogRequest:\n{}",
        imp_base
    );

    // 4. Go `*_test.go` test isolation + `short_var_declaration` return type (`srv, _ := server.NewServer(); srv.Handle(...)`)
    let imp_handle = ripgraph::run_impact(
        tmp.path(),
        "Server::Handle",
        None,
        2,
        10,
        2500,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_handle.contains("cmd/app/main.go")
            && imp_handle.contains("pkg/server/server_test.go [test]")
            && imp_handle.contains("prod_files=\"1\""),
        "Go Server::Handle must resolve cmd/app/main.go (prod) and tag server_test.go as [test]:\n{}",
        imp_handle
    );

    // 5. Go sentinel error `ErrNotFound` indexed and searchable via `query`
    let q = ripgraph::run_query(
        tmp.path(),
        "ErrNotFound sentinel error",
        2000,
        2,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        q.contains("ErrNotFound") && q.contains("pkg/store/store.go"),
        "Go top-level sentinel error var ErrNotFound must be indexed and searchable:\n{}",
        q
    );
}

#[test]
fn v088_slice_path_type_method_bare_file_exact_self_calls_waterfill_outline_and_rust_cfg_macros() {
    let tmp = TempDir::new().unwrap();

    // 1. Rust file with `cfg_coop! { ... }` wrapped function + `macro_rules!` + `OtherType::new()` + self-call
    write_test_file(
        &tmp,
        "src/coop/mod.rs",
        r#"
macro_rules! impl_handler {
    ($t:ty) => { impl $t {} };
}

pub fn budget() -> usize {
    128
}

cfg_coop! {
    /// Poll cooperative budget inside cfg_coop! macro wrapper
    pub fn poll_proceed(remaining: usize) -> bool {
        if remaining == 0 {
            return poll_proceed(1);
        }
        remaining > 0
    }
}

pub struct Builder;
pub struct OtherBuilder;

impl OtherBuilder {
    pub fn new() -> Self {
        OtherBuilder
    }
}

impl Builder {
    pub fn new() -> Self {
        let _other = OtherBuilder::new();
        Builder
    }

    pub fn run(&self) -> bool {
        poll_proceed(budget())
    }
}
"#,
    );

    // 2. Large file (50 functions) + tiny sibling files to verify water-filling `--outline`
    let mut big_rs = String::new();
    for i in 0..50 {
        big_rs.push_str(&format!("pub fn helper_{:02}(x: usize) -> usize {{ x + {} }}\n", i, i));
    }
    write_test_file(&tmp, "src/big.rs", &big_rs);
    write_test_file(&tmp, "src/small_a.rs", "pub fn alpha() {}\n");
    write_test_file(&tmp, "src/small_b.rs", "pub fn beta() {}\n");

    let stats = ripgraph::index_repo(tmp.path(), 400, true).unwrap();
    assert!(stats.files_total >= 4);

    // A. Rust `cfg_coop! { ... }` wrapped `poll_proceed` is indexed with exact original line number (> 10)
    //    AND its recursive self-call does NOT trigger false `coverage="partial"`!
    let imp_pp = ripgraph::run_impact(
        tmp.path(),
        "poll_proceed",
        None,
        2,
        10,
        2500,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_pp.contains("symbol=\"poll_proceed\"")
            && imp_pp.contains("lines=\"12-17\"")
            && imp_pp.contains("coverage=\"exact\"")
            && imp_pp.contains("Builder::run"),
        "cfg_coop!-wrapped poll_proceed must be indexed at exact lines 12-17 with coverage=\"exact\":\n{}",
        imp_pp
    );

    // B. Scoped `Builder::new` must NOT flag `OtherBuilder::new()` as unresolved same-name -> `coverage="exact"`
    let imp_new = ripgraph::run_impact(
        tmp.path(),
        "src/coop/mod.rs:Builder::new",
        None,
        2,
        10,
        2500,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_new.contains("symbol=\"Builder::new\"") && imp_new.contains("coverage=\"exact\""),
        "path:Type::Method impact must resolve Builder::new with coverage=\"exact\" (ignoring OtherBuilder::new):\n{}",
        imp_new
    );

    // C. Module-qualified `coop::budget` lookup resolves `src/coop/mod.rs:budget`
    let imp_mod = ripgraph::run_impact(
        tmp.path(),
        "coop::budget",
        None,
        2,
        10,
        2000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_mod.contains("symbol=\"budget\"") && imp_mod.contains("src/coop/mod.rs"),
        "Module-qualified coop::budget must resolve src/coop/mod.rs:budget:\n{}",
        imp_mod
    );

    // D. `ripgraph slice path:Type::Method` AND `ripgraph slice <bare-file>` BOTH resolve cleanly (never shown="0")
    let sl = ripgraph::run_slice(
        tmp.path(),
        &[
            "src/coop/mod.rs:Builder::run".to_string(),
            "src/small_a.rs".to_string(),
        ],
        3000,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        sl.contains("shown=\"2\"")
            && sl.contains("Builder::run")
            && sl.contains("pub fn alpha()"),
        "slice must support both path:Type::Method and bare file paths:\n{}",
        sl
    );

    // E. Rust `macro_rules! impl_handler` is indexed and appears in `--outline`, and water-filling
    //    gives `src/big.rs` all 50 functions without truncating while budget has plenty of headroom!
    let ol = ripgraph::run_outline(
        tmp.path(),
        &[
            "src/coop/mod.rs".to_string(),
            "src/big.rs".to_string(),
            "src/small_a.rs".to_string(),
            "src/small_b.rs".to_string(),
        ],
        5000,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        ol.contains("impl_handler")
            && ol.contains("helper_49")
            && !ol.contains("more symbols"),
        "outline must include macro_rules! impl_handler and water-fill all 50 helpers in big.rs:\n{}",
        ol
    );
}

#[test]
fn v090_laya_semantic_turbocharger_risk_triage_intent_disambig_roles_and_lifecycle() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    };

    // Guard to always restore process env vars even if assertions fail
    struct EnvGuard {
        old_url: Option<String>,
        old_home: Option<String>,
    }
    impl Drop for EnvGuard {
        fn drop(&mut self) {
            match &self.old_url {
                Some(v) => std::env::set_var("RIPGRAPH_LAYA_URL", v),
                None => std::env::remove_var("RIPGRAPH_LAYA_URL"),
            }
            match &self.old_home {
                Some(v) => std::env::set_var("RIPGRAPH_HOME", v),
                None => std::env::remove_var("RIPGRAPH_HOME"),
            }
        }
    }
    let _guard = EnvGuard {
        old_url: std::env::var("RIPGRAPH_LAYA_URL").ok(),
        old_home: std::env::var("RIPGRAPH_HOME").ok(),
    };

    // Start a deterministic in-process mock Laya `/health` + `/v1/systemone` HTTP server
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();

    let stop_flag = Arc::new(AtomicBool::new(false));
    let role_calls = Arc::new(AtomicUsize::new(0));
    let stop_bg = stop_flag.clone();
    let role_calls_bg = role_calls.clone();

    let handle = std::thread::spawn(move || {
        while !stop_bg.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
                    let mut buf = vec![0u8; 32768];
                    let mut total = 0usize;
                    let mut header_end = None;
                    let mut content_len = 0usize;
                    while total < buf.len() {
                        match stream.read(&mut buf[total..]) {
                            Ok(0) => break,
                            Ok(n) => {
                                total += n;
                                if header_end.is_none() {
                                    if let Some(pos) =
                                        buf[..total].windows(4).position(|w| w == b"\r\n\r\n")
                                    {
                                        header_end = Some(pos + 4);
                                        let hdr = String::from_utf8_lossy(&buf[..pos]);
                                        for line in hdr.lines() {
                                            if let Some((k, v)) = line.split_once(':') {
                                                if k.eq_ignore_ascii_case("content-length") {
                                                    content_len = v.trim().parse().unwrap_or(0);
                                                }
                                            }
                                        }
                                    }
                                }
                                if let Some(he) = header_end {
                                    if total >= he + content_len {
                                        break;
                                    }
                                }
                            }
                            Err(_) => break,
                        }
                    }
                    let req_str = String::from_utf8_lossy(&buf[..total]);
                    let first_line = req_str.lines().next().unwrap_or("");
                    let body_json = if first_line.contains("/health") {
                        r#"{"status":"ok"}"#.to_string()
                    } else if first_line.contains("/v1/systemone") {
                        let body_slice = header_end
                            .map(|he| &buf[he..total.min(he + content_len)])
                            .unwrap_or(&[]);
                        let v: serde_json::Value =
                            serde_json::from_slice(body_slice).unwrap_or_default();
                        let state = v.get("state").and_then(|s| s.as_str()).unwrap_or("");
                        let q_obj = v.get("questions").and_then(|q| q.as_object());
                        if q_obj.map(|m| m.contains_key("risk")).unwrap_or(false) {
                            let (ch, p_break) = if state.contains("api_checkout") {
                                ("will_break", 0.91)
                            } else if state.contains("safe_retry") {
                                ("safe", 0.22)
                            } else {
                                ("will_break", 0.58)
                            };
                            serde_json::json!({
                                "model": "laya",
                                "answers": {
                                    "risk": {
                                        "type": "choice",
                                        "choice": ch,
                                        "probabilities": {
                                            "will_break": p_break,
                                            "safe": 1.0 - p_break
                                        }
                                    }
                                }
                            })
                            .to_string()
                        } else if q_obj.map(|m| m.contains_key("rel")).unwrap_or(false) {
                            let p_rel = if state.contains("dedup_guard") {
                                0.96
                            } else {
                                0.28
                            };
                            serde_json::json!({
                                "model": "laya",
                                "answers": {
                                    "rel": {
                                        "type": "choice",
                                        "choice": if p_rel >= 0.5 { "relevant" } else { "irrelevant" },
                                        "probabilities": {
                                            "relevant": p_rel,
                                            "irrelevant": 1.0 - p_rel
                                        }
                                    }
                                }
                            })
                            .to_string()
                        } else if q_obj.map(|m| m.contains_key("match")).unwrap_or(false) {
                            let p_match = if state.contains("math_vec") { 0.14 } else { 0.92 };
                            serde_json::json!({
                                "model": "laya",
                                "answers": {
                                    "match": {
                                        "type": "choice",
                                        "choice": if p_match >= 0.5 { "same_target" } else { "unrelated_method" },
                                        "probabilities": {
                                            "same_target": p_match,
                                            "unrelated_method": 1.0 - p_match
                                        }
                                    }
                                }
                            })
                            .to_string()
                        } else {
                            role_calls_bg.fetch_add(1, Ordering::SeqCst);
                            let role = if state.contains("auth.rs") {
                                "auth"
                            } else if state.contains("storage.rs") {
                                "storage"
                            } else if state.contains("router.rs") {
                                "routing"
                            } else {
                                "core"
                            };
                            serde_json::json!({
                                "model": "laya",
                                "answers": {
                                    "role": {
                                        "type": "choice",
                                        "choice": role,
                                        "probabilities": { role: 0.95 }
                                    }
                                }
                            })
                            .to_string()
                        }
                    } else {
                        r#"{"error":"not found"}"#.to_string()
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body_json.len(),
                        body_json
                    );
                    let _ = stream.write_all(resp.as_bytes());
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let tmp_home = TempDir::new().unwrap();
    let mock_url = format!("http://127.0.0.1:{}", port);
    std::env::set_var("RIPGRAPH_HOME", tmp_home.path());
    std::env::set_var("RIPGRAPH_LAYA_URL", &mock_url);

    // 1. M1.1 Lifecycle config & status check (using local dummy overrides)
    let dummy_bin = tmp_home.path().join("llama-server-mock");
    let dummy_gguf = tmp_home.path().join("Laya-Q8_0.gguf");
    std::fs::write(&dummy_bin, b"mock").unwrap();
    std::fs::write(&dummy_gguf, b"gguf").unwrap();
    let cfg = ripgraph::laya::install_laya(
        Some(dummy_gguf.to_str().unwrap()),
        Some(dummy_bin.to_str().unwrap()),
        Some(port),
        false,
    )
    .unwrap();
    assert_eq!(cfg.port, port);
    let st = ripgraph::laya::laya_status();
    assert!(st.running && st.model_exists && st.llama_server_exists);
    assert!(ripgraph::laya::stop_laya().unwrap().is_none());

    // Build test repo covering Risk Triage, Zero-Identifier Intent Search, Disambiguation, & Roles
    let tmp = TempDir::new().unwrap();
    write_test_file(
        &tmp,
        "src/lease.rs",
        r#"
pub fn acquire_lease(key: &str) -> u64 {
    key.len() as u64
}
"#,
    );
    write_test_file(
        &tmp,
        "src/auth.rs",
        r#"
use crate::lease::acquire_lease;

pub fn api_checkout(key: &str) -> u64 {
    let token = acquire_lease(key);
    token + 1
}
"#,
    );
    write_test_file(
        &tmp,
        "src/storage.rs",
        r#"
use crate::lease::acquire_lease;

fn safe_retry(key: &str) -> Option<u64> {
    let val = acquire_lease(key);
    Some(val).or(None)
}
"#,
    );
    write_test_file(
        &tmp,
        "src/router.rs",
        r#"
use crate::lease::acquire_lease;

fn log_route_event(key: &str) -> u64 {
    acquire_lease(key)
}
"#,
    );
    // 4 scattered files for zero-identifier intent search (note: dedup_guard uses different
    // wording from the user's conceptual query so BM25 alone ranks it below generic webhook fns!)
    write_test_file(
        &tmp,
        "src/webhooks_a.rs",
        r#"
/// Handles incoming webhook delivery payload parsing and validation.
pub fn parse_webhook(raw: &str) -> &str { raw }
"#,
    );
    write_test_file(
        &tmp,
        "src/webhooks_b.rs",
        r#"
/// Records incoming webhook delivery attempt metadata.
pub fn record_delivery(id: &str) -> usize { id.len() }
"#,
    );
    write_test_file(
        &tmp,
        "src/webhooks_c.rs",
        r#"
/// Inspects the idempotency ledger so already-seen webhook keys are skipped safely.
pub fn dedup_guard(event_id: &str) -> bool { !event_id.is_empty() }
"#,
    );
    write_test_file(
        &tmp,
        "src/webhooks_d.rs",
        r#"
/// Dispatches webhook delivery callback over HTTP transport.
pub fn send_webhook(url: &str) -> bool { !url.is_empty() }
"#,
    );
    // Python dynamic-call disambiguation scenario (2 classes share method name `process` so
    // untyped `vec.process(1)` is genuinely unresolved statically!)
    write_test_file(
        &tmp,
        "py/billing.py",
        r#"
class BillingEngine:
    def process(self, amount):
        return amount * 100
"#,
    );
    write_test_file(
        &tmp,
        "py/math_vec.py",
        r#"
class VectorMath:
    def process(self, v):
        return v
"#,
    );
    write_test_file(
        &tmp,
        "py/audit.py",
        r#"
class AuditLog:
    def process(self, entry):
        return entry
"#,
    );
    write_test_file(
        &tmp,
        "py/math_vec_caller.py",
        r#"
from .billing import BillingEngine
from .math_vec import VectorMath
from .audit import AuditLog

def normalize(vec):
    _ = (BillingEngine, VectorMath, AuditLog)
    return vec.process(1)
"#,
    );

    ripgraph::index_repo(tmp.path(), 50, true).unwrap();

    // 2. M1.2 Semantic Risk Triage on `impact --task` (even when prod_hop1_count <= hub_cap!)
    let imp_laya = ripgraph::run_impact(
        tmp.path(),
        "acquire_lease",
        Some("return Result instead of u64 on lock contention"),
        2,
        10,
        3500,
        ClassifierBackend::Auto,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_laya.contains("classifier=\"laya(risk-triage)\"")
            && imp_laya.contains("<risk_triage")
            && imp_laya.contains("[HIGH")
            && imp_laya.contains("[SAFE"),
        "impact --task with Laya online must emit <risk_triage> with HIGH and SAFE tiers:\n{}",
        imp_laya
    );
    let pos_high = imp_laya.find("api_checkout").unwrap();
    let pos_safe = imp_laya.find("safe_retry").unwrap();
    assert!(
        pos_high < pos_safe,
        "HIGH risk caller (api_checkout) must appear before SAFE caller (safe_retry):\n{}",
        imp_laya
    );

    // Zero-daemon standalone check: `--classifier none` must emit NO <risk_triage>
    let imp_off = ripgraph::run_impact(
        tmp.path(),
        "acquire_lease",
        Some("return Result instead of u64"),
        2,
        10,
        3500,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(!imp_off.contains("<risk_triage"));

    // 3. M1.3 Zero-Identifier Intent Search on `query`
    let q_out = ripgraph::run_query(
        tmp.path(),
        "stop duplicate webhook delivery replays",
        2500,
        2,
        ClassifierBackend::Auto,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    let pos_dedup = q_out.find("name=\"dedup_guard\"").unwrap_or(usize::MAX);
    let pos_parse = q_out.find("name=\"parse_webhook\"").unwrap_or(usize::MAX);
    assert!(
        q_out.contains("classifier=\"laya(intent)\"") && pos_dedup < pos_parse,
        "Zero-identifier conceptual query across scattered files must engage laya(intent) and promote dedup_guard above parse_webhook:\n{}",
        q_out
    );

    // 4. M1.4a Dynamic-call disambiguation upgrades coverage="semantic-verified" when all noise
    let imp_py = ripgraph::run_impact(
        tmp.path(),
        "BillingEngine.process",
        None,
        2,
        10,
        2500,
        ClassifierBackend::Auto,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_py.contains("coverage=\"semantic-verified\"") && imp_py.contains("[unlikely"),
        "Unresolved math_vec.py site must be annotated [unlikely] and upgrade coverage to semantic-verified:\n{}",
        imp_py
    );

    // 5. M1.4b Architectural Role Labeling + SQLite cache hit on 2nd run
    let map1 = ripgraph::run_map_with_options(
        tmp.path(),
        None,
        2000,
        OutputFormat::Xml,
        false,
        true,
        ClassifierBackend::Auto,
    )
    .unwrap();
    let calls_after_first = role_calls.load(Ordering::SeqCst);
    assert!(
        map1.contains("semantic=\"laya\"")
            && map1.contains("role=\"auth\"")
            && map1.contains("role=\"storage\"")
            && calls_after_first > 0,
        "1st map --semantic must classify roles via Laya:\n{}",
        map1
    );

    let map2 = ripgraph::run_map_with_options(
        tmp.path(),
        None,
        2000,
        OutputFormat::Xml,
        false,
        true,
        ClassifierBackend::Auto,
    )
    .unwrap();
    assert_eq!(
        role_calls.load(Ordering::SeqCst),
        calls_after_first,
        "2nd map --semantic must hit SQLite file_roles cache with 0 extra Laya calls!"
    );
    assert!(
        map2.contains("semantic=\"laya(cached)\"") && map2.contains("role=\"auth\""),
        "2nd map --semantic must report cached semantic roles:\n{}",
        map2
    );

    stop_flag.store(true, Ordering::Relaxed);
    let _ = handle.join();
}

#[test]
fn v010_batch1_hygiene_global_storage_hooks_install_watch_and_doctor() {
    let tmp = TempDir::new().unwrap();
    // Simulate a git repository directory structure (`.git/info`, `.git/hooks`)
    std::fs::create_dir_all(tmp.path().join(".git").join("info")).unwrap();
    write_test_file(&tmp, "src/lib.rs", "pub fn alpha() -> i32 { 1 }\n");

    // 1. Indexing auto-updates `.git/info/exclude` without touching `.gitignore`
    ripgraph::index_repo(tmp.path(), 10, true).unwrap();
    let exclude = std::fs::read_to_string(tmp.path().join(".git").join("info").join("exclude"))
        .unwrap();
    assert!(exclude.contains(".ripgraph/"));
    assert!(!tmp.path().join(".gitignore").exists());

    // 2. `ripgraph install --agent all --hooks` writes CLAUDE.md, AGENTS.md, Cursor, Windsurf,
    //    Claude PostToolUse hook, and all 3 git hooks idempotently!
    let rep = ripgraph::setup::install_agent_setup(
        tmp.path(),
        &["all".to_string()],
        true,
    )
    .unwrap();
    assert_eq!(rep.updated_files.len(), 9);
    assert_eq!(rep.git_hooks.len(), 3);
    assert!(rep.claude_hook.is_some());
    assert!(tmp.path().join("CLAUDE.md").is_file());
    assert!(tmp.path().join("AGENTS.md").is_file());
    assert!(tmp.path().join(".cursor/rules/ripgraph.mdc").is_file());
    assert!(tmp.path().join(".windsurfrules").is_file());
    assert!(tmp.path().join("GEMINI.md").is_file());
    assert!(tmp.path().join(".clinerules").is_file());
    assert!(tmp.path().join("OPENCODE.md").is_file());
    assert!(tmp.path().join(".rules").is_file());
    assert!(tmp.path().join("CONVENTIONS.md").is_file());
    let claude_settings_local =
        std::fs::read_to_string(tmp.path().join(".claude/settings.local.json")).unwrap();
    assert!(
        claude_settings_local.contains("PostToolUse")
            && claude_settings_local.contains("ripgraph sync")
    );
    assert_eq!(rep.claude_hook.as_deref(), Some(".claude/settings.local.json"));
    assert!(
        !tmp.path().join(".claude/settings.json").exists(),
        "default install must not write tracked .claude/settings.json"
    );
    // Opt-in shared hook writes tracked `.claude/settings.json`
    let rep_shared = ripgraph::setup::install_agent_setup_with_options(
        tmp.path(),
        &["claude".to_string()],
        true,
        false,
    )
    .unwrap();
    assert_eq!(rep_shared.claude_hook.as_deref(), Some(".claude/settings.json"));
    assert!(tmp.path().join(".claude/settings.json").is_file());

    // Idempotent re-run must not duplicate the block
    let _ = ripgraph::setup::install_agent_setup(tmp.path(), &["claude".to_string()], true).unwrap();
    let claude_md = std::fs::read_to_string(tmp.path().join("CLAUDE.md")).unwrap();
    assert_eq!(claude_md.matches("<!-- ripgraph:start -->").count(), 1);

    // 3. `ripgraph doctor` reports healthy index, clean exclude, 3/3 hooks, 4 agent docs
    let doc = ripgraph::setup::run_doctor(tmp.path()).unwrap();
    assert_eq!(doc["index"]["exists"], true);
    assert_eq!(doc["git"]["info_exclude_clean"], true);
    assert_eq!(doc["git"]["hooks_installed"], 3);
    assert_eq!(doc["agents"]["configured"].as_array().unwrap().len(), 9);

    // 4. `hooks remove` cleans all 3 hooks cleanly
    let removed = ripgraph::setup::remove_git_hooks(tmp.path()).unwrap();
    assert_eq!(removed.len(), 3);
    assert!(ripgraph::setup::git_hooks_status(tmp.path())
        .iter()
        .all(|(_, ok)| !ok));

    // 5. `run_watch` (bounded 1 tick) picks up newly added files (`src/beta.rs` + agent markdowns)
    write_test_file(&tmp, "src/beta.rs", "pub fn beta() -> i32 { 2 }\n");
    let synced = ripgraph::run_watch(tmp.path(), 250, Some(1)).unwrap();
    assert!(synced >= 1, "expected watch to sync newly added files, got {}", synced);

    // 6. Global storage path resolution check
    let old_storage = std::env::var("RIPGRAPH_STORAGE").ok();
    let old_home = std::env::var("RIPGRAPH_HOME").ok();
    let tmp_home = TempDir::new().unwrap();
    std::env::set_var("RIPGRAPH_HOME", tmp_home.path());
    std::env::set_var("RIPGRAPH_STORAGE", "global");
    let global_db = ripgraph::store::resolve_db_path(tmp.path());
    assert!(global_db.starts_with(tmp_home.path().join("repos")));
    match old_storage {
        Some(v) => std::env::set_var("RIPGRAPH_STORAGE", v),
        None => std::env::remove_var("RIPGRAPH_STORAGE"),
    }
    match old_home {
        Some(v) => std::env::set_var("RIPGRAPH_HOME", v),
        None => std::env::remove_var("RIPGRAPH_HOME"),
    }
}

#[test]
fn a_slice_by_line_names_the_function_of_that_very_file() {
    let tmp = TempDir::new().unwrap();
    write_test_file(&tmp, "tests/util.rs", "pub fn at_the_root() {\n    work();\n}\n");
    for i in 0..10 {
        write_test_file(&tmp, &format!("crates/c{i}/tests/util.rs"), &format!("pub fn in_crate_{i}() {{\n    work();\n}}\n"));
    }
    ripgraph::index_repo(tmp.path(), 50, true).unwrap();
    let slice = |spec: &str| ripgraph::run_slice(tmp.path(), &[spec.to_string()], 4000, OutputFormat::Xml, false).unwrap();
    // The function itself, not some lines of the file.
    let root = slice("tests/util.rs:2");
    assert!(root.contains("at_the_root") && root.contains("1-3"), "{root}");
    assert!(slice("c7/tests/util.rs:2").contains("in_crate_7"));
}

#[test]
fn v010_batch2_diff_path_arch_and_multi_target_slice() {
    let tmp = TempDir::new().unwrap();
    write_test_file(
        &tmp,
        "src/api/handler.rs",
        r#"
use crate::service::orders::create_order;

pub fn handle_http_post(id: &str) -> u64 {
    create_order(id)
}
"#,
    );
    write_test_file(
        &tmp,
        "src/service/orders.rs",
        r#"
use crate::db::repo::save_row;

pub fn create_order(id: &str) -> u64 {
    save_row(id)
}

pub fn cancel_order(id: &str) -> bool {
    !id.is_empty()
}
"#,
    );
    write_test_file(
        &tmp,
        "src/db/repo.rs",
        r#"
pub fn save_row(id: &str) -> u64 {
    id.len() as u64
}
"#,
    );

    ripgraph::index_repo(tmp.path(), 10, true).unwrap();

    // 1. Multi-target shorthand `file:Sym1,Sym2` in `slice`
    let sl = ripgraph::run_slice(
        tmp.path(),
        &["src/service/orders.rs:create_order,cancel_order".to_string()],
        3000,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        sl.contains("shown=\"2\"") && sl.contains("create_order") && sl.contains("cancel_order"),
        "file:Sym1,Sym2 shorthand must expand and slice both symbols:\n{}",
        sl
    );

    // 2. `ripgraph path` finds 2-hop chain handle_http_post -> create_order -> save_row
    let path_out = ripgraph::run_path(
        tmp.path(),
        "handle_http_post",
        "save_row",
        6,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        path_out.contains("hops=\"2\"")
            && path_out.contains("handle_http_post")
            && path_out.contains("create_order")
            && path_out.contains("save_row"),
        "path must find 2-hop chain handle_http_post -> create_order -> save_row:\n{}",
        path_out
    );

    // 3. `ripgraph arch` aggregates modules & cross-module edges
    let arch_out = ripgraph::run_arch(
        tmp.path(),
        None,
        2500,
        false,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        arch_out.contains("src/api")
            && arch_out.contains("src/service")
            && arch_out.contains("src/db")
            && arch_out.contains("src/api -> src/service")
            && arch_out.contains("src/service -> src/db"),
        "arch must list modules and cross-module dependency edges:\n{}",
        arch_out
    );

    // 4. `ripgraph diff` maps git diff hunks to changed AST symbols and computes blast radius
    let git_ok = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(tmp.path())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if git_ok {
        let _ = std::process::Command::new("git")
            .args(["config", "user.email", "test@example.com"])
            .current_dir(tmp.path())
            .status();
        let _ = std::process::Command::new("git")
            .args(["config", "user.name", "Tester"])
            .current_dir(tmp.path())
            .status();
        let _ = std::process::Command::new("git")
            .args(["add", "src/"])
            .current_dir(tmp.path())
            .status();
        let _ = std::process::Command::new("git")
            .args(["commit", "-q", "-m", "init"])
            .current_dir(tmp.path())
            .status();
        // Modify `save_row` in working tree
        write_test_file(
            &tmp,
            "src/db/repo.rs",
            r#"
pub fn save_row(id: &str) -> u64 {
    (id.len() as u64) + 42
}
"#,
        );
        let diff_out = ripgraph::run_diff(
            tmp.path(),
            None,
            3000,
            ClassifierBackend::None,
            OutputFormat::Xml,
            true,
        )
        .unwrap();
        assert!(
            diff_out.contains("name=\"save_row\"") && diff_out.contains("src/service/orders.rs"),
            "diff must identify modified save_row and its caller file src/service/orders.rs:\n{}",
            diff_out
        );
    }
}

#[test]
fn v010_batch3_ui_overview_and_static_offline_export() {
    let tmp = TempDir::new().unwrap();
    write_test_file(
        &tmp,
        "src/api/server.rs",
        "use crate::db::store::save;\npub fn boot() { save(); }\n",
    );
    write_test_file(&tmp, "src/db/store.rs", "pub fn save() {}\n");
    ripgraph::index_repo(tmp.path(), 10, true).unwrap();

    let ov = ripgraph::ui::build_ui_overview(tmp.path()).unwrap();
    assert_eq!(ov["counts"]["files"], 2);
    assert!(ov["modules"].as_array().unwrap().len() >= 2);
    assert!(!ov["nodes"].as_array().unwrap().is_empty());

    let html_path = tmp.path().join("out").join("graph.html");
    ripgraph::ui::export_ui_html(tmp.path(), &html_path).unwrap();
    let html = std::fs::read_to_string(&html_path).unwrap();
    assert!(
        html.contains("ripgraph UI")
            && html.contains("src/api/server.rs")
            && html.contains("src/db/store.rs")
            && !html.contains("/*__STATIC_DATA__*/null"),
        "Static UI export must embed live JSON snapshot cleanly"
    );
}

#[test]
fn v010_batch4_c_cpp_ruby_php_parsers() {
    let tmp = TempDir::new().unwrap();

    // C
    write_test_file(
        &tmp,
        "c/engine.c",
        r#"
#include "engine.h"
int compute_checksum(int x) { return x * 31; }
int run_pipeline(int v) { return compute_checksum(v); }
"#,
    );
    // C++
    write_test_file(
        &tmp,
        "cpp/cache.cpp",
        r#"
namespace storage {
class CacheStore {
public:
    int fetch_entry(int id) { return id + 1; }
};
}
int read_through(storage::CacheStore* c, int id) {
    return c->fetch_entry(id);
}
"#,
    );
    // Ruby
    write_test_file(
        &tmp,
        "rb/billing.rb",
        r#"
require_relative "ledger"
class InvoiceService
  def finalize_invoice(id)
    id.to_s
  end
end
def handle_webhook(svc, id)
  svc.finalize_invoice(id)
end
"#,
    );
    // PHP
    write_test_file(
        &tmp,
        "php/mailer.php",
        r#"<?php
use App\Queue\Dispatcher;
class Mailer {
    public function send_receipt($user) {
        return $user;
    }
}
function notify_buyer($mailer, $u) {
    return $mailer->send_receipt($u);
}
"#,
    );

    let stats = ripgraph::index_repo(tmp.path(), 10, true).unwrap();
    assert_eq!(stats.files_total, 4);

    // Verify impact call resolution across all 4 newly supported languages
    for (target, expected_caller) in [
        ("compute_checksum", "run_pipeline"),
        ("fetch_entry", "read_through"),
        ("finalize_invoice", "handle_webhook"),
        ("send_receipt", "notify_buyer"),
    ] {
        let imp = ripgraph::run_impact(
            tmp.path(),
            target,
            None,
            2,
            10,
            2500,
            ClassifierBackend::None,
            OutputFormat::Xml,
            false,
        )
        .unwrap();
        assert!(
            imp.contains(expected_caller),
            "Impact for {} must find caller {}:\n{}",
            target,
            expected_caller,
            imp
        );
    }
}

#[test]
fn v0101_security_hardening_xss_host_check_git_arg_injection_and_filename_sanitization() {
    // 1. UI export escapes `<`/`>`/`&` inside JSON (blocks `</SCRIPT>` breakout) and has zero inline `onclick=`
    let tmp = TempDir::new().unwrap();
    write_test_file(
        &tmp,
        "src/untrusted.rs",
        "/// </SCRIPT><img src=x onerror=alert(1)>\npub fn safe_fn() {}\n",
    );
    ripgraph::index_repo(tmp.path(), 10, true).unwrap();
    let html_path = tmp.path().join("export.html");
    ripgraph::ui::export_ui_html(tmp.path(), &html_path).unwrap();
    let html = std::fs::read_to_string(&html_path).unwrap();
    assert!(!html.contains("onclick=\""), "UI must use data-* delegated handlers, never inline onclick=");
    assert!(!html.contains("</SCRIPT>"), "Exported HTML must escape uppercase </SCRIPT> inside JSON");

    // 2. DNS rebinding Host allowlist
    assert!(ripgraph::ui::is_allowed_host("127.0.0.1:7878", 7878));
    assert!(ripgraph::ui::is_allowed_host("localhost:7878", 7878));
    assert!(ripgraph::ui::is_allowed_host("[::1]:7878", 7878));
    assert!(!ripgraph::ui::is_allowed_host("evil.com:7878", 7878));
    assert!(!ripgraph::ui::is_allowed_host("127.0.0.1.evil.com:7878", 7878));
    assert!(!ripgraph::ui::is_allowed_host("127.0.0.1:9999", 7878));

    // 3. Git argument injection blocked in `git_diff_changed_lines`
    assert!(ripgraph::git::git_diff_changed_lines(tmp.path(), Some("--output=/tmp/pwn")).is_err());
    assert!(ripgraph::git::git_diff_changed_lines(tmp.path(), Some("--ext-diff")).is_err());

    // 4. Downloaded filename sanitizer strips path traversal & shell/PowerShell metacharacters
    assert_eq!(
        ripgraph::laya::sanitize_download_filename("https://x.test/../../evil';calc;'.zip?sig=1", "fallback.zip"),
        "evilcalc.zip"
    );
    assert_eq!(
        ripgraph::laya::sanitize_download_filename("https://x.test/..hidden", "fallback.gguf"),
        "hidden"
    );
    assert_eq!(
        ripgraph::laya::sanitize_download_filename("https://x.test/a..b.zip", "fallback.zip"),
        "fallback.zip"
    );
}

#[test]
fn v0110_batch_a_subfolders_worktrees_slice_hints_and_honest_query() {
    let tmp = TempDir::new().unwrap();
    // Simulate a git worktree: main common git dir + worktree `.git` file pointing to gitdir with `commondir`
    let main_git = tmp.path().join("main-git");
    let wt_gitdir = main_git.join("worktrees").join("wt1");
    let wt_root = tmp.path().join("wt1");
    fs::create_dir_all(main_git.join("refs").join("heads")).unwrap();
    fs::create_dir_all(&wt_gitdir).unwrap();
    fs::create_dir_all(wt_root.join("crates").join("app").join("src")).unwrap();

    let fake_sha = "0123456789abcdef0123456789abcdef01234567";
    fs::write(main_git.join("refs/heads/feature"), format!("{}\n", fake_sha)).unwrap();
    fs::write(wt_gitdir.join("HEAD"), "ref: refs/heads/feature\n").unwrap();
    fs::write(wt_gitdir.join("commondir"), "../..\n").unwrap();
    fs::write(
        wt_root.join(".git"),
        format!("gitdir: {}\n", wt_gitdir.display()),
    )
    .unwrap();

    fs::write(
        wt_root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"crates/app\"]\n",
    )
    .unwrap();
    fs::write(
        wt_root.join("crates/app/src/held.rs"),
        "pub fn card_of(id: u64) -> u64 { id + 1 }\n",
    )
    .unwrap();
    fs::write(
        wt_root.join("crates/app/src/other.rs"),
        "pub fn unrelated_helper() -> bool { true }\n",
    )
    .unwrap();

    // 1. Subfolder discovery walks up to the worktree root (never creating a stray `.ripgraph/` in subfolder)
    let sub = wt_root.join("crates").join("app");
    let discovered = ripgraph::discover_repo_root(&sub);
    assert_eq!(
        discovered.canonicalize().unwrap(),
        wt_root.canonicalize().unwrap()
    );
    let norm_spec = ripgraph::normalize_spec_from_cwd(&wt_root, &sub, "src/held.rs:card_of");
    assert_eq!(norm_spec, "crates/app/src/held.rs:card_of");

    // 2. Worktree git support: `git_head`, `ensure_git_info_exclude`, `install_git_hooks`, and `run_doctor`
    assert_eq!(
        ripgraph::git::git_head(&wt_root).as_deref(),
        Some(fake_sha)
    );
    ripgraph::index_repo(&wt_root, 10, true).unwrap();
    assert!(!sub.join(".ripgraph").exists());
    let exclude = fs::read_to_string(main_git.join("info/exclude")).unwrap();
    assert!(exclude.contains(".ripgraph/"));
    let hooks = ripgraph::setup::install_git_hooks(&wt_root).unwrap();
    assert_eq!(hooks.len(), 3);
    let doc = ripgraph::setup::run_doctor(&wt_root).unwrap();
    assert_eq!(doc["git"]["info_exclude_clean"], true);
    assert_eq!(doc["git"]["hooks_installed"], 3);

    // 3. `slice` emits `did_you_mean` when asking for a symbol in the wrong file + slices bare Cargo.toml
    let sl = ripgraph::run_slice(
        &wt_root,
        &[
            "crates/app/src/other.rs:card_of".to_string(),
            "Cargo.toml".to_string(),
        ],
        2000,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        sl.contains("<unresolved_slice") && sl.contains("crates/app/src/held.rs:card_of"),
        "expected did_you_mean pointing to held.rs:card_of, got:\n{}",
        sl
    );
    assert!(
        sl.contains("members = [\"crates/app\"]"),
        "expected bare Cargo.toml slice to succeed, got:\n{}",
        sl
    );

    // 4. Honest `query` on 0 matches: NEVER dumps unrelated PageRank hubs
    let q_miss = ripgraph::run_query(
        &wt_root,
        "zzzznonexistent_quantum_flux_symbol",
        2000,
        2,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        q_miss.contains("confidence=\"none\"") && !q_miss.contains("<symbol "),
        "expected honest empty query with confidence=none and zero hallucinated symbols, got:\n{}",
        q_miss
    );
}

#[test]
fn v0110_batch_b_rust_type_action_refs_workspace_tests_and_scripts() {
    let tmp = TempDir::new().unwrap();

    // Cargo workspace with two crates + integration test in `crates/core/tests/`
    write_test_file(
        &tmp,
        "crates/core/Cargo.toml",
        "[package]\nname = \"noteapp-core\"\nversion = \"0.1.0\"\n",
    );
    write_test_file(
        &tmp,
        "crates/ui/Cargo.toml",
        "[package]\nname = \"noteapp-ui\"\nversion = \"0.1.0\"\n",
    );
    write_test_file(
        &tmp,
        "crates/core/src/undo.rs",
        r#"
pub enum TreeUndo {
    Delete { id: u64 },
    Rename { old: String, new: String },
}

pub fn test_only_helper(x: i32) -> i32 {
    x * 2
}
"#,
    );
    write_test_file(
        &tmp,
        "crates/core/src/actions.rs",
        r#"
gpui::actions!(noteapp, [OpenNote, CloseTab]);
"#,
    );
    write_test_file(
        &tmp,
        "crates/ui/src/workspace.rs",
        r#"
use noteapp_core::undo::TreeUndo;
use noteapp_core::actions::OpenNote;

pub fn record_delete(id: u64) -> TreeUndo {
    TreeUndo::Delete { id }
}

pub fn handle_open_note(_action: &OpenNote) -> bool {
    true
}
"#,
    );
    write_test_file(
        &tmp,
        "crates/core/tests/undo_integration.rs",
        r#"
use noteapp_core::undo::test_only_helper;

#[test]
fn verifies_helper() {
    assert_eq!(test_only_helper(21), 42);
}
"#,
    );
    // PowerShell gate, Bash script, and SQL migration
    write_test_file(
        &tmp,
        "scripts/gate.ps1",
        r#"
# Run release gate checks
function Invoke-ReleaseGate {
    param([string]$Target)
    Test-ArtifactHash $Target
}

function Test-ArtifactHash {
    param([string]$Target)
    Write-Output $Target
}
"#,
    );
    write_test_file(
        &tmp,
        "scripts/deploy.sh",
        r#"
# Build release bundle
build_bundle() {
    echo "building"
}
"#,
    );
    write_test_file(
        &tmp,
        "migrations/001_notes.sql",
        r#"
-- Core notes table
CREATE TABLE IF NOT EXISTS notes (
    id INTEGER PRIMARY KEY,
    title TEXT NOT NULL
);

CREATE INDEX idx_notes_title ON notes(title);
"#,
    );

    ripgraph::index_repo(tmp.path(), 10, true).unwrap();

    // 1. `impact TreeUndo` finds `crates/ui/src/workspace.rs::record_delete` across workspace crates!
    let imp_undo = ripgraph::run_impact(
        tmp.path(),
        "TreeUndo",
        None,
        2,
        10,
        3000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_undo.contains("crates/ui/src/workspace.rs") && imp_undo.contains("record_delete"),
        "expected impact TreeUndo to find cross-crate user record_delete, got:\n{}",
        imp_undo
    );

    // 2. `impact OpenNote` finds GPUI `actions!` definition AND `handle_open_note` consumer!
    let imp_action = ripgraph::run_impact(
        tmp.path(),
        "OpenNote",
        None,
        2,
        10,
        3000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_action.contains("crates/core/src/actions.rs")
            && imp_action.contains("crates/ui/src/workspace.rs")
            && imp_action.contains("handle_open_note"),
        "expected impact OpenNote to find actions! def and handle_open_note usage, got:\n{}",
        imp_action
    );

    // 3. `impact test_only_helper` resolves `tests/undo_integration.rs` -> `src/undo.rs` and flags `test_only="true"`!
    let imp_test_only = ripgraph::run_impact(
        tmp.path(),
        "test_only_helper",
        None,
        2,
        10,
        3000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_test_only.contains("prod_hop1=\"0\"")
            && imp_test_only.contains("test_hop1=\"1\"")
            && imp_test_only.contains("test_only=\"true\"")
            && imp_test_only.contains("undo_integration.rs"),
        "expected test-only caller from crates/core/tests/undo_integration.rs, got:\n{}",
        imp_test_only
    );

    // 4. `.ps1`, `.sh`, and `.sql` files are indexed and work with `slice --outline`, `impact`, and `query`!
    let outl = ripgraph::run_outline(
        tmp.path(),
        &[
            "scripts/gate.ps1".to_string(),
            "scripts/deploy.sh".to_string(),
            "migrations/001_notes.sql".to_string(),
        ],
        2000,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(outl.contains("Invoke-ReleaseGate"), "missing PowerShell fn:\n{}", outl);
    assert!(outl.contains("build_bundle"), "missing Shell fn:\n{}", outl);
    assert!(outl.contains("notes") && outl.contains("idx_notes_title"), "missing SQL objects:\n{}", outl);

    let imp_ps = ripgraph::run_impact(
        tmp.path(),
        "Test-ArtifactHash",
        None,
        2,
        10,
        2000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_ps.contains("Invoke-ReleaseGate"),
        "expected PowerShell caller Invoke-ReleaseGate, got:\n{}",
        imp_ps
    );
}

#[test]
fn v0111_phase0_upgrade_auto_reindex_stdlib_guard_pub_use_path_and_scripts_sql() {
    let tmp = TempDir::new().unwrap();

    // Multi-crate Rust workspace: `app-cli` (alphabetically first `main`), `app` (connected `main`), `core` (`pub use` barrel)
    write_test_file(
        &tmp,
        "crates/app-cli/Cargo.toml",
        "[package]\nname = \"app-cli\"\nversion = \"0.1.0\"\n",
    );
    write_test_file(
        &tmp,
        "crates/app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n",
    );
    write_test_file(
        &tmp,
        "crates/core/Cargo.toml",
        "[package]\nname = \"app-core\"\nversion = \"0.1.0\"\n",
    );
    write_test_file(
        &tmp,
        "crates/app-cli/src/main.rs",
        "fn main() {\n    println!(\"cli\");\n}\n",
    );
    write_test_file(
        &tmp,
        "crates/core/src/lib.rs",
        "pub mod images;\npub use images::remove_unused_images;\n",
    );
    write_test_file(
        &tmp,
        "crates/core/src/images.rs",
        r#"
use std::fs;

pub fn remove_unused_images(path: &str) {
    let _ = fs::remove_file(path);
    let _ = std::fs::remove_file(path);
}
"#,
    );
    write_test_file(
        &tmp,
        "crates/core/src/block.rs",
        "pub fn remove_file(id: &str) -> bool { !id.is_empty() }\n",
    );
    write_test_file(
        &tmp,
        "crates/app/src/main.rs",
        r#"
use app_core::remove_unused_images;

fn main() {
    remove_unused_images("a.png");
    app_core::images::remove_unused_images("b.png");
}
"#,
    );

    // Top-level PowerShell script with ZERO `function` definitions + SQL migration `042_exact_border.sql`
    write_test_file(
        &tmp,
        "scripts/check-backup.ps1",
        "# Backup gate verification script\nparam([string]$Vault)\nif (-not (Test-Path $Vault)) { exit 1 }\n",
    );
    write_test_file(
        &tmp,
        "migrations/042_exact_border.sql",
        "-- Add exact border color column\nALTER TABLE notes ADD COLUMN border_hex TEXT;\n",
    );
    // Competing Rust file with plain words `check`, `backup`, `exact`, `border`
    write_test_file(
        &tmp,
        "crates/app/src/style.rs",
        "pub fn check_border_style(exact: bool) -> bool { exact }\n",
    );

    ripgraph::index_repo(tmp.path(), 10, true).unwrap();

    // 1. `fs::remove_file` and `std::fs::remove_file` must NOT falsely link to `crates/core/src/block.rs:remove_file`!
    let imp_block = ripgraph::run_impact(
        tmp.path(),
        "crates/core/src/block.rs:remove_file",
        None,
        2,
        10,
        2500,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_block.contains("prod_hop1=\"0\"") && !imp_block.contains("images.rs"),
        "std::fs::remove_file must NOT link to block.rs:remove_file:\n{}",
        imp_block
    );

    // 2. `impact remove_unused_images` finds BOTH `pub use` barrel call AND inline `app_core::images::` call from `main`!
    let imp_cleanup = ripgraph::run_impact(
        tmp.path(),
        "remove_unused_images",
        None,
        2,
        10,
        2500,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_cleanup.contains("crates/app/src/main.rs") && imp_cleanup.contains("main"),
        "expected impact remove_unused_images to include caller from crates/app/src/main.rs:\n{}",
        imp_cleanup
    );

    // 3. `path main remove_unused_images` automatically skips disconnected `app-cli/src/main.rs` and finds `app/src/main.rs`!
    let path_out = ripgraph::run_path(
        tmp.path(),
        "main",
        "remove_unused_images",
        4,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        path_out.contains("crates/app/src/main.rs:main")
            && path_out.contains("crates/core/src/images.rs:remove_unused_images")
            && !path_out.contains("count=\"0\""),
        "expected multi-candidate path to pick connected crates/app/src/main.rs:main:\n{}",
        path_out
    );

    // 4. Plain-word queries find top-level `.ps1` gate script and `042` SQL migration!
    let q_ps1 = ripgraph::run_query(
        tmp.path(),
        "check-backup gate script",
        2500,
        2,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        q_ps1.contains("scripts/check-backup.ps1"),
        "expected 'check-backup gate script' to find scripts/check-backup.ps1:\n{}",
        q_ps1
    );

    let q_sql = ripgraph::run_query(
        tmp.path(),
        "migration 42 exact border",
        2500,
        2,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        q_sql.contains("migrations/042_exact_border.sql"),
        "expected 'migration 42 exact border' to find migrations/042_exact_border.sql:\n{}",
        q_sql
    );

    // 5. Seamless schema upgrade: downgrade `schema_version` to "7" while keeping `git_head` set,
    //    then verify `run_query(..., auto_sync = true)` automatically re-indexes without manual `ripgraph index`!
    {
        let st = GraphStore::open(tmp.path()).unwrap();
        st.set_meta("schema_version", "7").unwrap();
        st.set_meta("git_head", "deadbeefdeadbeefdeadbeefdeadbeefdeadbeef")
            .unwrap();
    }
    let q_after_upgrade = ripgraph::run_query(
        tmp.path(),
        "remove_unused_images",
        2000,
        2,
        ClassifierBackend::None,
        OutputFormat::Xml,
        true,
    )
    .unwrap();
    assert!(
        q_after_upgrade.contains("crates/core/src/images.rs"),
        "expected auto_sync to seamlessly re-index after schema version upgrade:\n{}",
        q_after_upgrade
    );

    // 6. Exported UI HTML uses matching JSON fields (`j.items`, `s.symbol`, `sl.content`, `sl.lines`)
    let ui_path = tmp.path().join("ui.html");
    ripgraph::ui::export_ui_html(tmp.path(), &ui_path).unwrap();
    let html = fs::read_to_string(&ui_path).unwrap();
    assert!(
        html.contains("j.items || j.symbols")
            && html.contains("sl.content ?? sl.code")
            && html.contains("sl.lines")
    );
}

#[test]
fn v0120_phase1_dead_cycles_louvain_find_report_diff_tests_and_cross_lang_refs() {
    let tmp = TempDir::new().unwrap();

    // Rust files with a cycle (`alpha.rs <-> beta.rs`), an unused internal fn, a test-only internal fn, and a live fn
    write_test_file(
        &tmp,
        "src/mod_a/alpha.rs",
        r#"
use crate::mod_b::beta::from_beta;

pub fn from_alpha(x: i32) -> i32 {
    if x > 0 { from_beta(x - 1) } else { live_helper(x) }
}

fn live_helper(x: i32) -> i32 { x + 1 }
fn totally_unused_helper(x: i32) -> i32 { x + 2 }
fn only_tested_helper(x: i32) -> i32 { x * 3 }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tests_internal_helper() {
        assert_eq!(only_tested_helper(2), 6);
        assert_eq!(from_alpha(0), 1);
    }
}
"#,
    );
    write_test_file(
        &tmp,
        "src/mod_b/beta.rs",
        r#"
use crate::mod_a::alpha::from_alpha;

pub fn from_beta(x: i32) -> i32 {
    if x > 0 { from_alpha(x - 1) } else { 0 }
}
"#,
    );

    // TypeScript/TSX type + React component references
    write_test_file(
        &tmp,
        "web/types.ts",
        "export interface AuthConfig { issuer: string; }\n",
    );
    write_test_file(
        &tmp,
        "web/NoteCard.tsx",
        "export class NoteCard { render() { return null; } }\n",
    );
    write_test_file(
        &tmp,
        "web/App.tsx",
        r#"
import { AuthConfig } from "./types";
import { NoteCard } from "./NoteCard";

export function renderApp(cfg: AuthConfig) {
    return <NoteCard title={cfg.issuer} />;
}
"#,
    );

    // Python type hint + exception references
    write_test_file(
        &tmp,
        "py/errors.py",
        "class BillingError(Exception):\n    pass\n",
    );
    write_test_file(
        &tmp,
        "py/charge.py",
        r#"
from py.errors import BillingError

def charge_user(amount: int) -> None:
    if amount <= 0:
        raise BillingError("invalid")
"#,
    );

    // Go struct composite literal + type annotation references
    write_test_file(
        &tmp,
        "go/config.go",
        "package app\n\ntype ServerConfig struct { Port int }\n",
    );
    write_test_file(
        &tmp,
        "go/server.go",
        r#"
package app

func DefaultConfig() ServerConfig {
    return ServerConfig{Port: 8080}
}
"#,
    );

    ripgraph::index_repo(tmp.path(), 10, true).unwrap();

    // 1. `ripgraph dead` separates truly `unused` vs `test_only` internal functions cleanly
    let dead_xml = ripgraph::run_dead(tmp.path(), None, false, None, OutputFormat::Xml, false).unwrap();
    assert!(
        dead_xml.contains("<unused ")
            && dead_xml.contains("totally_unused_helper")
            && dead_xml.contains("<test_only ")
            && dead_xml.contains("only_tested_helper")
            && dead_xml.contains("tests_internal_helper")
            && !dead_xml.contains("live_helper"),
        "unexpected dead code report:\n{}",
        dead_xml
    );

    // 2. `ripgraph cycles` detects both file-level and module-level circular dependencies
    let file_cyc = ripgraph::run_cycles(tmp.path(), "file", OutputFormat::Xml, false).unwrap();
    assert!(
        file_cyc.contains("src/mod_a/alpha.rs") && file_cyc.contains("src/mod_b/beta.rs"),
        "expected file cycle alpha <-> beta:\n{}",
        file_cyc
    );
    let mod_cyc = ripgraph::run_cycles(tmp.path(), "module", OutputFormat::Xml, false).unwrap();
    assert!(
        mod_cyc.contains("src/mod_a") && mod_cyc.contains("src/mod_b"),
        "expected module cycle mod_a <-> mod_b:\n{}",
        mod_cyc
    );

    // 3. `ripgraph arch --clusters` runs pure-Rust Louvain communities + God Nodes + cycles
    let clusters = ripgraph::run_arch_with_options(
        tmp.path(),
        None,
        2500,
        false,
        true,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        clusters.contains("mode=\"louvain_clusters\"")
            && clusters.contains("<god_nodes>")
            && clusters.contains("<cycles"),
        "unexpected louvain arch output:\n{}",
        clusters
    );

    // 4. `ripgraph find` filters structurally by kind & caller count
    let found = ripgraph::run_find(
        tmp.path(),
        &ripgraph::graph::FindFilter {
            kind: Some(ripgraph::model::SymbolKind::Function),
            path_prefix: Some("src/mod_a"),
            name_contains: None,
            min_callers: Some(1),
            max_callers: None,
            exported_only: false,
            unused_only: false,
            include_tests: false,
            limit: 20,
        },
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        found.contains("from_alpha")
            && found.contains("live_helper")
            && !found.contains("totally_unused_helper"),
        "unexpected find output:\n{}",
        found
    );

    // 5. `ripgraph report --out GRAPH_REPORT.md` generates deterministic markdown report
    let rep_path = tmp.path().join("GRAPH_REPORT.md");
    let md = ripgraph::run_report(tmp.path(), Some(&rep_path), false).unwrap();
    assert!(rep_path.is_file());
    assert!(
        md.contains("## Top God Nodes")
            && md.contains("## Louvain Functional Communities")
            && md.contains("## Circular Dependencies")
            && md.contains("totally_unused_helper"),
        "unexpected GRAPH_REPORT.md:\n{}",
        md
    );

    // 6. Cross-language `References` edges for TS/TSX, Python, and Go
    let imp_ts = ripgraph::run_impact(
        tmp.path(),
        "AuthConfig",
        None,
        2,
        10,
        2000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_ts.contains("web/App.tsx") && imp_ts.contains("renderApp"),
        "expected TS interface ref AuthConfig -> renderApp:\n{}",
        imp_ts
    );

    let imp_jsx = ripgraph::run_impact(
        tmp.path(),
        "NoteCard",
        None,
        2,
        10,
        2000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_jsx.contains("web/App.tsx") && imp_jsx.contains("renderApp"),
        "expected TSX component ref NoteCard -> renderApp:\n{}",
        imp_jsx
    );

    let imp_py = ripgraph::run_impact(
        tmp.path(),
        "BillingError",
        None,
        2,
        10,
        2000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_py.contains("py/charge.py") && imp_py.contains("charge_user"),
        "expected Python exception ref BillingError -> charge_user:\n{}",
        imp_py
    );

    let imp_go = ripgraph::run_impact(
        tmp.path(),
        "ServerConfig",
        None,
        2,
        10,
        2000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_go.contains("go/server.go") && imp_go.contains("DefaultConfig"),
        "expected Go struct ref ServerConfig -> DefaultConfig:\n{}",
        imp_go
    );

    // 7. `ripgraph diff --tests` (plain & XML) maps modified Rust function to impacted test file
    let init_ok = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(tmp.path())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if init_ok {
        let _ = std::process::Command::new("git")
            .args(["config", "user.email", "test@example.com"])
            .current_dir(tmp.path())
            .status();
        let _ = std::process::Command::new("git")
            .args(["config", "user.name", "Test"])
            .current_dir(tmp.path())
            .status();
        let _ = std::process::Command::new("git")
            .args(["add", "src"])
            .current_dir(tmp.path())
            .status();
        let _ = std::process::Command::new("git")
            .args(["commit", "-q", "-m", "init"])
            .current_dir(tmp.path())
            .status();

        // Modify `only_tested_helper` in `src/mod_a/alpha.rs`
        let alpha_path = tmp.path().join("src/mod_a/alpha.rs");
        let cur = fs::read_to_string(&alpha_path).unwrap();
        fs::write(&alpha_path, cur.replace("x * 3", "x * 4")).unwrap();

        let diff_plain = ripgraph::run_diff_with_options(
            tmp.path(),
            None,
            2500,
            ClassifierBackend::None,
            OutputFormat::Xml,
            true,
            true,
            true,
        )
        .unwrap();
        assert!(
            diff_plain.contains("src/mod_a/alpha.rs"),
            "expected diff --tests --format plain to list impacted test file:\n{}",
            diff_plain
        );
    }
}

#[test]
fn v0120_phase2_ui_overview_clusters_cycles_and_privacy_export() {
    let tmp = TempDir::new().unwrap();

    write_test_file(
        &tmp,
        "src/api/routes.rs",
        "use crate::service::orders::create_order;\npub fn post_order(id: &str) -> u64 { create_order(id) }\n",
    );
    write_test_file(
        &tmp,
        "src/service/orders.rs",
        "use crate::db::repo::save_row;\npub fn create_order(id: &str) -> u64 { save_row(id) }\n",
    );
    write_test_file(
        &tmp,
        "src/db/repo.rs",
        "use crate::service::orders::create_order;\npub fn save_row(id: &str) -> u64 { if id.is_empty() { create_order(\"x\") } else { id.len() as u64 } }\n",
    );

    ripgraph::index_repo(tmp.path(), 10, true).unwrap();

    // 1. Static overview (default) includes Louvain clusters, God Nodes, cycles, and NEVER exposes abs_root
    let ov_static = ripgraph::ui::build_ui_overview(tmp.path()).unwrap();
    assert_eq!(ov_static["counts"]["files"], 3);
    assert!(ov_static["abs_root"].is_null(), "Static overview must never expose local abs_root");
    assert!(!ov_static["clusters"].as_array().unwrap().is_empty());
    assert!(!ov_static["god_nodes"].as_array().unwrap().is_empty());
    assert!(
        !ov_static["file_cycles"].as_array().unwrap().is_empty(),
        "Expected orders.rs <-> repo.rs cycle in UI overview"
    );
    let nodes = ov_static["nodes"].as_array().unwrap();
    assert!(nodes.iter().any(|n| n["in_cycle"] == true));
    assert!(nodes.iter().all(|n| n["cluster"].is_string()));

    // 2. Live overview includes abs_root for VS Code deep-links
    let ov_live = ripgraph::ui::build_ui_overview_with_options(tmp.path(), true).unwrap();
    assert!(
        ov_live["abs_root"].as_str().map(|s| !s.is_empty()).unwrap_or(false),
        "Live overview must include abs_root for VS Code links"
    );

    // 3. Static HTML export contains all 4 Phase 2 views, Cmd+K palette, syntax highlighter,
    //    zero inline onclick=, and zero leaked local filesystem paths
    let out_html = tmp.path().join("phase2-ui.html");
    ripgraph::ui::export_ui_html(tmp.path(), &out_html).unwrap();
    let html = fs::read_to_string(&out_html).unwrap();
    assert!(html.contains("id=\"arch-canvas\""));
    assert!(html.contains("id=\"graph-canvas\""));
    assert!(html.contains("id=\"dag-canvas\""));
    assert!(html.contains("id=\"view-health\""));
    assert!(html.contains("id=\"cmd-modal\""));
    assert!(html.contains("function highlightLine("));
    assert!(!html.contains("onclick=\""));
    assert!(!html.contains("</SCRIPT>"));
    let live_root = ov_live["abs_root"].as_str().unwrap();
    assert!(
        !html.contains(live_root),
        "Exported static HTML must never leak local filesystem path: {}",
        live_root
    );
}

#[test]
fn v0121_field_review_self_methods_cycles_dead_callbacks_reexports_and_sql_border_hex() {
    let tmp = TempDir::new().unwrap();

    // Workspace with `core` crate, `ui` crate, `mcp` crate, `spikes/` binary, `.mjs` bench script, and SQL migration
    write_test_file(
        &tmp,
        "crates/core/Cargo.toml",
        "[package]\nname = \"app-core\"\nversion = \"0.1.0\"\n",
    );
    write_test_file(
        &tmp,
        "crates/ui/Cargo.toml",
        "[package]\nname = \"app-ui\"\nversion = \"0.1.0\"\n",
    );
    write_test_file(
        &tmp,
        "crates/mcp/Cargo.toml",
        "[package]\nname = \"app-mcp\"\nversion = \"0.1.0\"\n",
    );

    // 0. Workspace Cargo.toml + crate manifests so `app_core::store::clean_unused_images` resolves cross-crate
    write_test_file(
        &tmp,
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/core\", \"crates/mcp\", \"crates/ui\"]\n",
    );
    write_test_file(
        &tmp,
        "crates/core/Cargo.toml",
        "[package]\nname = \"app-core\"\nversion = \"0.1.0\"\n",
    );
    write_test_file(
        &tmp,
        "crates/mcp/Cargo.toml",
        "[package]\nname = \"app-mcp\"\nversion = \"0.1.0\"\n",
    );
    write_test_file(
        &tmp,
        "crates/ui/Cargo.toml",
        "[package]\nname = \"app-ui\"\nversion = \"0.1.0\"\n",
    );

    // 1. `core`: store free fn `clean_unused_images`, re-exported helpers, and Rust SQL string mentioning `border_hex`
    write_test_file(
        &tmp,
        "crates/core/src/lib.rs",
        r#"
pub mod store;
pub mod names;
pub use names::{canvas_file_name, cards_tsv_file_name};
"#,
    );
    write_test_file(
        &tmp,
        "crates/core/src/names.rs",
        r#"
pub fn canvas_file_name(id: &str) -> String { format!("{}.canvas", id) }
pub fn cards_tsv_file_name(id: &str) -> String { format!("{}.tsv", id) }
"#,
    );
    write_test_file(
        &tmp,
        "crates/core/src/store.rs",
        r#"
pub struct Id(pub [u8; 8]);
impl Id {
    pub fn to_bytes(&self) -> [u8; 8] { self.0 }
}

pub fn clean_unused_images(dir: &str) -> usize {
    let meta = std::fs::metadata(dir).unwrap();
    if meta.is_file() { 0 } else { 1 }
}

pub fn execute_border_update(val: &str) -> String {
    format!("UPDATE notes SET border_hex = '{}'", val)
}

#[cfg(test)]
impl Id {
    fn make_test_id() -> Self { Id([0; 8]) }
}

fn make_test_helper_fn() -> usize { 42 }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn t_helper() {
        let _ = Id::make_test_id();
        assert_eq!(make_test_helper_fn(), 42);
    }
}
"#,
    );

    // 2. `mcp`: unrelated free fn `is_file` — `meta.is_file()` in `store.rs` must NEVER link here!
    write_test_file(
        &tmp,
        "crates/mcp/src/clients.rs",
        r#"
fn is_file(p: &str) -> bool { !p.is_empty() }
fn group_json(item: &str) -> String { item.to_string() }
fn close_requests() -> bool { true }
fn register_handlers(items: Vec<&str>) -> (Option<fn() -> bool>, Vec<String>) {
    let mapped = items.into_iter().map(group_json).collect();
    (Some(close_requests), mapped)
}
pub fn boot_mcp() {
    let _ = is_file("a");
    let _ = register_handlers(vec!["x"]);
}
// 4 genuinely dead functions to verify `--limit 2` truncation disclosure
fn truly_dead_one() -> i32 { 1 }
fn truly_dead_two() -> i32 { 2 }
fn truly_dead_three() -> i32 { 3 }
fn truly_dead_four() -> i32 { 4 }
"#,
    );

    // 3. `ui`: split-file `impl NotesPage` (`notes_page.rs` + `trash_folders.rs`)
    write_test_file(
        &tmp,
        "crates/ui/src/notes_page.rs",
        r#"
pub struct NotesPage;
impl NotesPage {
    pub fn clean_unused_images(&mut self, _cx: &str) -> usize {
        app_core::store::clean_unused_images("vault")
    }
}
"#,
    );
    write_test_file(
        &tmp,
        "crates/ui/src/trash_folders.rs",
        r#"
use crate::notes_page::NotesPage;
impl NotesPage {
    pub fn empty_trash(&mut self, cx: &str) -> usize {
        self.clean_unused_images(cx)
    }
}
"#,
    );

    // 4. Unrelated `spikes/` binary and `.mjs` bench script calling same-name functions
    write_test_file(
        &tmp,
        "spikes/probe.rs",
        "fn main() { let x = \"a\"; let _ = x.is_file(); }\n",
    );
    write_test_file(
        &tmp,
        "scripts/bench.mjs",
        "export function runBench(meta) { return meta.is_file() + clean_unused_images(); }\n",
    );

    // 5. SQL migration containing `border_hex`
    write_test_file(
        &tmp,
        "migrations/0042_exact_border.sql",
        "-- Add border_hex column\nALTER TABLE notes ADD COLUMN border_hex TEXT;\n",
    );

    ripgraph::index_repo(tmp.path(), 10, true).unwrap();

    // A: `impact crates/mcp/src/clients.rs:is_file` must NOT include `store.rs` or `spikes/probe.rs` or `bench.mjs`!
    let imp_is_file = ripgraph::run_impact(
        tmp.path(),
        "crates/mcp/src/clients.rs:is_file",
        None,
        2,
        10,
        2500,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        !imp_is_file.contains("store.rs")
            && !imp_is_file.contains("spikes/probe.rs")
            && !imp_is_file.contains("bench.mjs"),
        "meta.is_file() / bench.mjs must NOT link to mcp/clients.rs:is_file:\n{}",
        imp_is_file
    );

    // B: `impact crates/core/src/store.rs:clean_unused_images` must NOT flag `trash_folders.rs` (`self.clean_unused_images(cx)`)
    //    as an unresolved caller — `trash_folders.rs` resolves cleanly to `NotesPage::clean_unused_images`!
    let imp_store = ripgraph::run_impact(
        tmp.path(),
        "crates/core/src/store.rs:clean_unused_images",
        None,
        2,
        10,
        2500,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_store.contains("coverage=\"exact\"")
            && imp_store.contains("crates/ui/src/notes_page.rs")
            && !imp_store.contains("unresolved_same_name"),
        "self.clean_unused_images(cx) in trash_folders.rs must resolve to NotesPage::clean_unused_images, not pollute store::clean_unused_images:\n{}",
        imp_store
    );
    // And `impact crates/ui/src/notes_page.rs:clean_unused_images` MUST resolve `trash_folders.rs::empty_trash`!
    let imp_page = ripgraph::run_impact(
        tmp.path(),
        "crates/ui/src/notes_page.rs:clean_unused_images",
        None,
        2,
        10,
        2500,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_page.contains("crates/ui/src/trash_folders.rs") && imp_page.contains("empty_trash"),
        "split-file `impl NotesPage` self.clean_unused_images(cx) must resolve to NotesPage::clean_unused_images:\n{}",
        imp_page
    );

    // C: `ripgraph cycles` must report ZERO fake cycles across crates, `spikes/`, and `.mjs`!
    let cyc = ripgraph::run_cycles(tmp.path(), "file", OutputFormat::Xml, false).unwrap();
    assert!(
        cyc.contains("count=\"0\"")
            && !cyc.contains("bench.mjs")
            && !cyc.contains("spikes/probe.rs"),
        "Expected zero fake cross-crate / .mjs cycles:\n{}",
        cyc
    );

    // D: `ripgraph dead --include-exported --limit 0` (unlimited) and `--limit 2` (capped):
    //    - Must NOT flag value/callback fns (`close_requests`, `group_json`)
    //    - Must NOT flag `pub use` re-exports (`canvas_file_name`, `cards_tsv_file_name`)
    //    - Must NOT leak `#[cfg(test)] impl` (`| Id::make_test_id`) or `make_test_helper_fn` as dead/test_only symbols
    //    - `--limit 0` shows all 4 `truly_dead_*` fns; `--limit 2` explicitly discloses truncation!
    let dead_all = ripgraph::run_dead_with_limit(
        tmp.path(),
        None,
        true,
        None,
        0,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        !dead_all.contains("close_requests")
            && !dead_all.contains("group_json")
            && !dead_all.contains("canvas_file_name")
            && !dead_all.contains("cards_tsv_file_name")
            && !dead_all.contains("| Id::make_test_id")
            && !dead_all.contains("make_test_helper_fn")
            && dead_all.contains("truly_dead_one")
            && dead_all.contains("truly_dead_four")
            && dead_all.contains("unused_truncated=\"0\""),
        "dead --limit 0 must exclude callbacks, re-exports, and test helpers while showing all dead fns:\n{}",
        dead_all
    );
    let dead = ripgraph::run_dead_with_limit(
        tmp.path(),
        None,
        true,
        None,
        2,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        dead.contains("unused_shown=\"2\"")
            && dead.contains("unused_truncated=\"")
            && !dead.contains("unused_truncated=\"0\"")
            && dead.contains("more unused symbols omitted"),
        "dead must explicitly disclose truncation when capped by --limit:\n{}",
        dead
    );

    // E: `ripgraph query border_hex` must surface `migrations/0042_exact_border.sql`!
    let q_border = ripgraph::run_query(
        tmp.path(),
        "border_hex",
        2500,
        2,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        q_border.contains("migrations/0042_exact_border.sql"),
        "query border_hex must surface migrations/0042_exact_border.sql:\n{}",
        q_border
    );
}

#[test]
fn v0122_field_review_cargo_dag_untyped_dot_cycles_dead_filters_and_nl_sql_ranking() {
    let tmp = TempDir::new().unwrap();

    // Workspace DAG: `app-model` (leaf, NO dep on `app-calendar`) <- `app-calendar` <- `app-ui`
    write_test_file(
        &tmp,
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/app-model\", \"crates/app-calendar\", \"crates/app-ui\"]\n",
    );
    write_test_file(
        &tmp,
        "crates/app-model/Cargo.toml",
        "[package]\nname = \"app-model\"\nversion = \"0.1.0\"\n\n[dependencies]\nserde = \"1\"\n",
    );
    write_test_file(
        &tmp,
        "crates/app-calendar/Cargo.toml",
        "[package]\nname = \"app-calendar\"\nversion = \"0.1.0\"\n\n[dependencies]\napp-model = { path = \"../app-model\" }\n",
    );
    write_test_file(
        &tmp,
        "crates/app-ui/Cargo.toml",
        "[package]\nname = \"app-ui\"\nversion = \"0.1.0\"\n\n[dependencies]\napp-model.workspace = true\napp-calendar = { path = \"../app-calendar\" }\n",
    );

    // 1. `app-model`: has `lib.rs` with `mod items; mod store;` + `items.rs` using `crate::Id`
    //    (normal Rust module tree must NOT form a fake file-level cycle!)
    //    Also calls `span.format_zone()` on a local var typed `Span` (an external type name
    //    that also exists in `app-calendar`, which `Cargo.toml` forbids `app-model` from reaching!)
    write_test_file(
        &tmp,
        "crates/app-model/src/lib.rs",
        r#"
pub mod items;
pub mod store;
pub use items::Id;
"#,
    );
    write_test_file(
        &tmp,
        "crates/app-model/src/items.rs",
        r#"
pub struct Id(pub u64);
pub fn parse_span(span: Span) -> String {
    // External `Span` type — must NEVER resolve across crates to unreachable `app-calendar::ics::Span`!
    span.format_zone()
}
"#,
    );
    write_test_file(
        &tmp,
        "crates/app-model/src/store.rs",
        r#"
use crate::Id;

pub struct Writer;
impl Writer {
    pub fn open(_p: &str) -> Self { Writer }
    pub fn remove_unused_images(&self, id: &Id) -> usize {
        clean_unused_images(id)
    }
}

pub fn clean_unused_images(_id: &Id) -> usize {
    // Delete unused images from disk
    42
}

pub struct Document;
impl Document {
    pub fn is_untouched(&self) -> bool {
        true
    }
}

pub fn unused_model_helper() -> i32 {
    99
}
"#,
    );

    // 2. `app-calendar`: depends on `app-model`; defines PRIVATE `Zones::when` + `Span::format_zone`
    write_test_file(
        &tmp,
        "crates/app-calendar/src/lib.rs",
        "pub mod ics;\n",
    );
    write_test_file(
        &tmp,
        "crates/app-calendar/src/ics.rs",
        r#"
use app_model::Id;

pub struct Zones;
impl Zones {
    fn when(&self, raw: &str) -> bool {
        !raw.is_empty()
    }
    pub fn resolve(&self, id: &Id, raw: &str) -> bool {
        let _ = id.0;
        self.when(raw)
    }
}

pub fn parse_ics_line(raw: &str) -> bool {
    let zones = make_zones_unknown();
    zones.when(raw)
}

pub struct Span;
impl Span {
    pub fn format_zone(&self) -> String {
        "UTC".to_string()
    }
}
"#,
    );

    // 3. `app-ui`: calls external GPUI-style builder `.when(...)` many times (must NEVER attach to `Zones::when`!),
    //    has a launch entrypoint calling `clean_unused_images`, a Windows COM `TypeWatch_Impl`, and a Rust trait impl!
    write_test_file(
        &tmp,
        "crates/app-ui/src/lib.rs",
        "pub mod view;\npub mod win_watch;\npub mod tabs;\npub mod storage;\npub mod spaces;\npub mod shell;\npub mod tabs_caller;\n",
    );
    write_test_file(
        &tmp,
        "crates/app-ui/src/tabs_caller.rs",
        r#"
use crate::tabs::Workspace;

pub fn make_external_collections(raw: &str) -> usize {
    // External stdlib / third-party `::new()` calls in a file importing `Workspace`:
    // NONE of these may falsely attach as callers of `Workspace::new`!
    let _b = Box::new(raw.len());
    let _v: Vec<usize> = Vec::new();
    let _m = serde_json::Map::new();
    let _w: Option<Workspace> = None;
    raw.len()
}
"#,
    );
    write_test_file(
        &tmp,
        "crates/app-ui/src/shell.rs",
        r#"
use crate::tabs::Workspace;

pub fn boot_workspace() -> Workspace {
    Workspace::new("main")
}
"#,
    );
    // Grouped `use` test: `spaces.rs` declares `pub mod saved_store;` and re-exports `pub use saved_store as saved;`
    // while `tabs.rs` imports it inside a multi-line grouped `use` with comments + nested `{...}`!
    write_test_file(
        &tmp,
        "crates/app-ui/src/spaces.rs",
        r#"
pub mod saved_store;
pub mod layout;
pub const BAR_WIDTH: usize = 240;
pub use saved_store as saved_reexp;
"#,
    );
    write_test_file(
        &tmp,
        "crates/app-ui/src/spaces/layout.rs",
        "pub struct Pane; pub struct Grid;\n",
    );
    write_test_file(
        &tmp,
        "crates/app-ui/src/spaces/saved_store.rs",
        r#"
// Method with the SAME name defined BEFORE the free function in the same module:
// `saved_store::from_json(...)` MUST link ONLY to the free fn `from_json`, NEVER to `SavedFilter::from_json`!
pub struct SavedFilter;
impl SavedFilter {
    pub fn from_json(_raw: &str) -> Self {
        SavedFilter
    }
}

pub fn load_saved_layout(raw: &str) -> usize {
    raw.len() + 7
}
pub fn from_json(raw: &str) -> usize {
    raw.len() + 11
}
pub fn from_json_cb(raw: &str) -> Option<usize> {
    Some(raw.len() + 13)
}
pub fn from_json_turbo<T>(_raw: &str) -> usize {
    std::mem::size_of::<T>()
}
#[cfg(test)]
mod tests {
    #[test]
    fn t_saved_layout() {
        let _ = super::SavedFilter::from_json("abc");
        assert_eq!(super::load_saved_layout("abc"), 10);
        assert_eq!(super::from_json("abc"), 14);
        assert_eq!(super::from_json_cb("abc"), Some(16));
        assert_eq!(super::from_json_turbo::<u64>("abc"), 8);
    }
}
"#,
    );
    write_test_file(
        &tmp,
        "crates/app-ui/src/storage.rs",
        r#"
use app_model::Id;

pub struct AppWriter;
impl AppWriter {
    pub(crate) fn remove_unused_images_local(&self, id: &Id) -> usize {
        app_model::store::clean_unused_images(id)
    }
}
"#,
    );
    // Rust 2018 module tree: `tabs.rs` declares `mod state;` (`tabs/state.rs`) and `mod saved;` (`tabs/saved.rs`)
    // and `tabs/child.rs` uses `use super::{saved, state};` + calls `state::zooms_from_json(...)` / `saved::from_json(...)`
    write_test_file(
        &tmp,
        "crates/app-ui/src/tabs.rs",
        r#"
mod state;
mod saved;
mod child;
use crate::spaces::{
    BAR_WIDTH,
    // nested braces + comments + module imported inside grouped use!
    layout::{Pane, Grid},
    saved_store,
};

pub struct Workspace;
impl Workspace {
    pub fn new(_label: &str) -> Self {
        let cx = external_ctx();
        let _ = cx.new(|_| 1usize);
        Workspace
    }
}

pub struct Tabs;
impl Tabs {
    pub fn from_json(raw: &str) -> usize {
        raw.len()
    }
}

pub fn load_tabs(raw: &str) -> (usize, usize) {
    let _ = (BAR_WIDTH, std::mem::size_of::<Pane>(), std::mem::size_of::<Grid>());
    let a = state::zooms_from_json(raw) + Tabs::from_json(raw);
    let b = saved::from_json(raw)
        + saved_store::load_saved_layout(raw)
        + saved_store::from_json(raw)
        + Some(raw).and_then(saved_store::from_json_cb).unwrap_or(0)
        + saved_store::from_json_turbo::<u64>(raw);
    (a + child::extra_load(raw), b)
}
"#,
    );
    write_test_file(
        &tmp,
        "crates/app-ui/src/tabs/state.rs",
        r#"
pub(super) fn zooms_from_json(raw: &str) -> usize {
    raw.len()
}
#[cfg(test)]
mod tests {
    #[test]
    fn t_zooms() {
        assert_eq!(super::zooms_from_json("hi"), 2);
    }
}
"#,
    );
    write_test_file(
        &tmp,
        "crates/app-ui/src/tabs/saved.rs",
        r#"
pub(super) fn from_json(raw: &str) -> usize {
    raw.len() + 1
}
#[cfg(test)]
mod tests {
    #[test]
    fn t_saved() {
        assert_eq!(super::from_json("hi"), 3);
    }
}
"#,
    );
    write_test_file(
        &tmp,
        "crates/app-ui/src/tabs/child.rs",
        r#"
use super::{saved, state};

pub(super) fn extra_load(raw: &str) -> usize {
    state::zooms_from_json(raw) + saved::from_json(raw)
}
"#,
    );
    // Add 10 competing `fn main()` binaries in `examples/` and `spikes/` so plain `path main clean_unused_images`
    // MUST search past candidate #8 to find `crates/app-ui/src/main.rs:main`!
    for idx in 0..10 {
        write_test_file(
            &tmp,
            &format!("spikes/tool_{:02}.rs", idx),
            "fn main() { let _ = 1; }\n",
        );
    }
    write_test_file(
        &tmp,
        "crates/app-model/examples/dump.rs",
        r#"
use app_model::store::Document;

fn main() {
    let doc = Document;
    let _ = doc.is_untouched();
}
"#,
    );
    write_test_file(
        &tmp,
        "crates/app-ui/src/view.rs",
        r#"
use app_model::Id;

pub struct NotesView;
pub trait RenderWidget {
    fn draw_panel(&self) -> usize;
}

impl RenderWidget for NotesView {
    fn draw_panel(&self) -> usize {
        1
    }
}

pub fn launch_cleanup(id: &Id) -> usize {
    let el = external_div();
    let _ = el.flex().when(true, |x| x);
    let _ = el.child().when(false, |x| x);
    app_model::store::clean_unused_images(id)
}
"#,
    );
    write_test_file(
        &tmp,
        "crates/app-ui/src/win_watch.rs",
        r#"
pub struct TypeWatch_Impl;
impl TypeWatch_Impl {
    pub fn OnChange(&self) -> i32 {
        0
    }
}
"#,
    );

    write_test_file(
        &tmp,
        "crates/app-ui/src/main.rs",
        r#"
use app_model::Id;

fn main() {
    let id = Id(1);
    // Match destructuring (`let (writer, _snap) = ...`) with untyped `writer`:
    // MUST link both cross-crate `pub` (`app-model.workspace = true`) AND same-crate `pub(crate)`!
    let (writer, _snap) = match storage_wait() {
        Ok(pair) => pair,
        Err(_) => return,
    };
    let _ = writer.remove_unused_images(&id);
    let _ = writer.remove_unused_images_local(&id);
}
"#,
    );

    // 4. SQL migration with a trigger + `note_version_image` table mentioning images + `border_hex` column
    write_test_file(
        &tmp,
        "migrations/0042_images_and_border.sql",
        r#"
CREATE TABLE note_version_image (
    id INTEGER PRIMARY KEY,
    image_path TEXT NOT NULL,
    unused_flag INTEGER DEFAULT 0,
    border_hex TEXT
);

CREATE TRIGGER trg_note_version_image_delete
AFTER DELETE ON note_version_image
BEGIN
    DELETE FROM note_version_image WHERE unused_flag = 1;
END;
"#,
    );

    // 5. `.mjs` bench harness checks (should be skipped in repo-wide `dead`) + dead PowerShell helper (MUST still be caught!)
    write_test_file(
        &tmp,
        "bench/checks.mjs",
        "export function checkRenderLatency() { return 1; }\nexport function checkMemoryBudget() { return 2; }\n",
    );
    write_test_file(
        &tmp,
        "scripts/helpers.ps1",
        "function Stop-Float {\n    param($Name)\n    Write-Output $Name\n}\n",
    );

    ripgraph::index_repo(tmp.path(), 10, true).unwrap();

    // A: `find` on `Zones::when` must have BOTH real same-file callers (`Zones::resolve` via `self.when`
    //    AND `parse_ics_line` via untyped `zones.when`), i.e. `prod_callers="2"`, NOT `0` and NOT GPUI's `.when()` calls from `app-ui`!
    let find_when = ripgraph::run_find(
        tmp.path(),
        &ripgraph::graph::FindFilter {
            kind: None,
            path_prefix: Some("crates/app-calendar"),
            name_contains: Some("when"),
            min_callers: None,
            max_callers: None,
            exported_only: false,
            unused_only: false,
            include_tests: false,
            limit: 20,
        },
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        find_when.contains("Zones::when") && find_when.contains("prod_callers=\"2\""),
        "Zones::when must have both real same-file callers (2), not 0 and not external .when() builder calls:\n{}",
        find_when
    );

    // A2: `path main clean_unused_images` and `impact` MUST still link `main` -> `Writer::remove_unused_images` -> `clean_unused_images`!
    let path_main = ripgraph::run_path(
        tmp.path(),
        "main",
        "clean_unused_images",
        6,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        path_main.contains("crates/app-ui/src/main.rs")
            && path_main.contains("remove_unused_images")
            && path_main.contains("clean_unused_images"),
        "path main clean_unused_images must still find the launch path through untyped writer.remove_unused_images:\n{}",
        path_main
    );
    let imp_clean = ripgraph::run_impact(
        tmp.path(),
        "crates/app-model/src/store.rs:clean_unused_images",
        None,
        3,
        10,
        2500,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_clean.contains("crates/app-ui/src/main.rs") && imp_clean.contains("remove_unused_images"),
        "impact on clean_unused_images must include main.rs via Writer::remove_unused_images:\n{}",
        imp_clean
    );
    let imp_local = ripgraph::run_impact(
        tmp.path(),
        "crates/app-ui/src/storage.rs:remove_unused_images_local",
        None,
        2,
        10,
        2500,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_local.contains("crates/app-ui/src/main.rs") && imp_local.contains("prod_hop1=\"1\""),
        "same-crate pub(crate) method called on untyped destructured `writer` must resolve:\n{}",
        imp_local
    );

    // A3: Module-prefixed calls (`state::zooms_from_json(...)`, `saved::from_json(...)`) via Rust 2018
    //     `mod state;` (`tabs.rs` -> `tabs/state.rs`) AND `use super::{saved, state};` (`tabs/child.rs`)
    //     MUST resolve as production callers (NOT `prod_hop1="0"` / `test_only="true"`!)
    let imp_zooms = ripgraph::run_impact(
        tmp.path(),
        "crates/app-ui/src/tabs/state.rs:zooms_from_json",
        None,
        2,
        10,
        2500,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_zooms.contains("crates/app-ui/src/tabs.rs")
            && imp_zooms.contains("crates/app-ui/src/tabs/child.rs")
            && !imp_zooms.contains("prod_hop1=\"0\""),
        "state::zooms_from_json(...) must resolve from both tabs.rs (mod state;) and tabs/child.rs (use super::state;):\n{}",
        imp_zooms
    );
    let imp_saved = ripgraph::run_impact(
        tmp.path(),
        "crates/app-ui/src/tabs/saved.rs:from_json",
        None,
        2,
        10,
        2500,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_saved.contains("crates/app-ui/src/tabs.rs")
            && imp_saved.contains("crates/app-ui/src/tabs/child.rs")
            && !imp_saved.contains("prod_hop1=\"0\""),
        "saved::from_json(...) must resolve from both tabs.rs and tabs/child.rs:\n{}",
        imp_saved
    );
    let imp_grouped = ripgraph::run_impact(
        tmp.path(),
        "crates/app-ui/src/spaces/saved_store.rs:load_saved_layout",
        None,
        2,
        10,
        2500,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_grouped.contains("crates/app-ui/src/tabs.rs") && !imp_grouped.contains("prod_hop1=\"0\""),
        "module imported inside grouped `use crate::spaces::{{ BAR_WIDTH, layout::{{...}}, saved_store }}` must resolve:\n{}",
        imp_grouped
    );
    // Same function calling BOTH `Tabs::from_json(...)` AND `saved_store::from_json(...)`,
    // PLUS callback value `.and_then(saved_store::from_json_cb)` AND turbofish `saved_store::from_json_turbo::<u64>(...)`:
    for sym in [
        "crates/app-ui/src/spaces/saved_store.rs:from_json",
        "crates/app-ui/src/spaces/saved_store.rs:from_json_cb",
        "crates/app-ui/src/spaces/saved_store.rs:from_json_turbo",
    ] {
        let imp = ripgraph::run_impact(
            tmp.path(),
            sym,
            None,
            2,
            10,
            2500,
            ClassifierBackend::None,
            OutputFormat::Xml,
            false,
        )
        .unwrap();
        assert!(
            imp.contains("crates/app-ui/src/tabs.rs") && !imp.contains("prod_hop1=\"0\""),
            "Expected tabs.rs production caller for {}:\n{}",
            sym,
            imp
        );
    }
    // And `SavedFilter::from_json` (a method in the same file) must NOT steal `saved_store::from_json(...)`!
    let imp_method_from_json = ripgraph::run_impact(
        tmp.path(),
        "crates/app-ui/src/spaces/saved_store.rs:SavedFilter::from_json",
        None,
        2,
        10,
        2500,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_method_from_json.contains("prod_hop1=\"0\"")
            && !imp_method_from_json.contains("crates/app-ui/src/tabs.rs"),
        "saved_store::from_json(...) must NOT falsely attach to SavedFilter::from_json:\n{}",
        imp_method_from_json
    );

    // A3-bis: `Workspace::new` must have ONLY its 1 real caller (`shell.rs:boot_workspace`),
    // NEVER `Box::new`, `Vec::new`, `serde_json::Map::new` (in `state.rs`), or `cx.new(...)` (in `tabs.rs`)!
    let imp_ws_new = ripgraph::run_impact(
        tmp.path(),
        "crates/app-ui/src/tabs.rs:Workspace::new",
        None,
        2,
        10,
        2500,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_ws_new.contains("prod_hop1=\"1\"")
            && imp_ws_new.contains("crates/app-ui/src/shell.rs")
            && !imp_ws_new.contains("crates/app-ui/src/tabs_caller.rs"),
        "Workspace::new must have only its 1 real caller (shell.rs), not Box::new/Vec::new/serde_json::Map::new/cx.new:\n{}",
        imp_ws_new
    );

    // A4: Calls from `examples/dump.rs` must count as real production callers (NOT test_only!)
    let imp_doc = ripgraph::run_impact(
        tmp.path(),
        "crates/app-model/src/store.rs:is_untouched",
        None,
        2,
        10,
        2500,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_doc.contains("crates/app-model/examples/dump.rs") && !imp_doc.contains("prod_hop1=\"0\""),
        "examples/dump.rs call to Document::is_untouched must count as a production caller:\n{}",
        imp_doc
    );

    // B: `cycles` at BOTH file and module level must report ZERO cycles!
    //    - `lib.rs` `mod items; mod store;` + `use crate::Id` must NOT create a fake file cycle
    //    - `app-model` (`Cargo.toml` leaf) and `app-calendar` must NOT create a fake module cycle
    let file_cyc = ripgraph::run_cycles(tmp.path(), "file", OutputFormat::Xml, false).unwrap();
    assert!(
        file_cyc.contains("count=\"0\""),
        "Expected zero file cycles (Rust mod tree + Cargo DAG must not form fake cycles):\n{}",
        file_cyc
    );
    let mod_cyc = ripgraph::run_cycles(tmp.path(), "module", OutputFormat::Xml, false).unwrap();
    assert!(
        mod_cyc.contains("count=\"0\""),
        "Expected zero module cycles (app-model cannot depend on app-calendar per Cargo.toml):\n{}",
        mod_cyc
    );

    // C: `dead --include-exported --limit 0`:
    //    - Must NOT report SQL trigger (`trg_note_version_image_delete`) or SQL table (`note_version_image`)
    //    - Must NOT report Windows COM `TypeWatch_Impl::OnChange`
    //    - Must NOT report Rust trait impl method `NotesView::draw_panel`
    //    - Must NOT report `bench/checks.mjs` exported bench checks
    //    - MUST STILL report genuinely dead Rust `unused_model_helper` and dead PowerShell `Stop-Float`!
    let dead = ripgraph::run_dead_with_limit(
        tmp.path(),
        None,
        true,
        None,
        0,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        !dead.contains("trg_note_version_image_delete")
            && !dead.contains("note_version_image")
            && !dead.contains("TypeWatch_Impl")
            && !dead.contains("draw_panel")
            && !dead.contains("checkRenderLatency")
            && !dead.contains("checkMemoryBudget")
            && !dead.contains("zooms_from_json")
            && !dead.contains("is_untouched")
            && dead.contains("unused_model_helper")
            && dead.contains("Stop-Float"),
        "dead must exclude SQL triggers, *_Impl, Rust trait impls, bench/*.mjs, and live mod-prefixed / examples/ callers while catching real dead Rust & PowerShell fns:\n{}",
        dead
    );

    // D: Sentence query "where are unused images deleted at launch" must rank Rust code
    //    (`clean_unused_images` / `launch_cleanup`) AHEAD of SQL migration `note_version_image`,
    //    while identifier query `border_hex` still surfaces `migrations/0042_images_and_border.sql`!
    let q_nl = ripgraph::run_query(
        tmp.path(),
        "where are unused images deleted at launch",
        2500,
        2,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    let rust_pos = q_nl
        .find("clean_unused_images")
        .or_else(|| q_nl.find("launch_cleanup"))
        .unwrap_or(usize::MAX);
    let sql_pos = q_nl.find("note_version_image").unwrap_or(usize::MAX);
    assert!(
        rust_pos < sql_pos && rust_pos < usize::MAX,
        "Natural-language query must rank Rust cleanup functions ahead of SQL migration table:\n{}",
        q_nl
    );

    let q_ident = ripgraph::run_query(
        tmp.path(),
        "border_hex",
        2500,
        2,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        q_ident.contains("migrations/0042_images_and_border.sql"),
        "Identifier query `border_hex` must still surface the SQL migration:\n{}",
        q_ident
    );
}

#[test]
fn v0123_python_httpx_field_review_barrels_type_checking_properties_with_external_overrides_and_md_fences() {
    let tmp = TempDir::new().unwrap();

    // 1. Package barrel `httpx/__init__.py` re-exporting `_api` via star import + explicit classes
    write_test_file(
        &tmp,
        "httpx/__init__.py",
        r#"from ._api import *
from ._auth import DigestAuth
from ._client import AsyncClient, BaseClient, Client
from ._models import Request, Response
from ._status_codes import codes
from ._transports.asgi import ASGITransport
from ._transports.base import AsyncBaseTransport, BaseTransport
from ._transports.default import HTTPTransport
from ._transports.mock import MockTransport
from ._transports.wsgi import WSGITransport
"#,
    );

    // 2. `_api.py`: `get(...)`, `stream(...)` using `with Client(...) as client:`
    write_test_file(
        &tmp,
        "httpx/_api.py",
        r#"from ._client import Client
from ._models import Response

def get(url: str) -> Response:
    with Client() as client:
        return client.get(url)

def stream(method: str, url: str) -> Response:
    with Client() as client:
        return client.stream(method, url)
"#,
    );

    // 3. `_models.py`: `if TYPE_CHECKING:` + lazy in-function import + `@property def text(self)` + `_CookieCompatRequest`
    write_test_file(
        &tmp,
        "httpx/_models.py",
        r#"import typing
import urllib.request

if typing.TYPE_CHECKING:
    from ._client import Client
    from ._transports.base import BaseTransport

class Request:
    def __init__(self, url: str) -> None:
        self.url = url

class Response:
    def __init__(self, raw: bytes) -> None:
        self._raw = raw
        self._request = None
        self.is_closed = False

    @property
    def text(self) -> str:
        return self._raw.decode("utf-8")

    @property
    def request(self) -> Request:
        return self._request

    @request.setter
    def request(self, value: Request) -> None:
        self._request = value

    def read_via_lazy(self) -> str:
        from ._client import BaseClient
        return BaseClient.__name__

class _CookieCompatRequest(urllib.request.Request):
    def add_unredirected_header(self, key: str, value: str) -> None:
        pass
"#,
    );

    // 4. `_client.py`: `BaseClient` (`@property is_closed`), `Client`, `AsyncClient`, `_send_single_request`
    write_test_file(
        &tmp,
        "httpx/_client.py",
        r#"from ._models import Request, Response
from ._transports.base import AsyncBaseTransport, BaseTransport

class BaseClient:
    def __init__(self, base_url: str = "") -> None:
        self._closed = False
        self._base_url = ""
        self.base_url = base_url

    @property
    def is_closed(self) -> bool:
        return self._closed

    @property
    def base_url(self) -> str:
        return self._base_url

    @base_url.setter
    def base_url(self, url: str) -> None:
        self._base_url = url

    @property
    def timeout(self) -> float:
        return 5.0

    @timeout.setter
    def timeout(self, value: float) -> None:
        pass

    def _merge_url(self, url: str) -> str:
        return self.base_url + url

class Client(BaseClient):
    def __init__(self, transport: BaseTransport | None = None) -> None:
        super().__init__()
        self._transport = transport

    def _transport_for_url(
        self, url: str
    ) -> BaseTransport:
        return self._transport

    def get(self, url: str) -> Response:
        req = Request(self._merge_url(url))
        return self._send_single_request(req)

    def stream(self, method: str, url: str) -> Response:
        req = Request(url)
        return self._send_single_request(req)

    def _send_single_request(self, request: Request) -> Response:
        transport = self._transport_for_url(request.url)
        response = transport.handle_request(request)
        response.request = request
        return response

class AsyncClient(BaseClient):
    def __init__(self, transport: AsyncBaseTransport | None = None) -> None:
        super().__init__()
        self._transport = transport

    def _transport_for_url(
        self, url: str
    ) -> AsyncBaseTransport:
        return self._transport

    async def stream(self, method: str, url: str) -> Response:
        req = Request(url)
        return await self._send_single_request(req)

    async def _send_single_request(self, request: Request) -> Response:
        transport = self._transport_for_url(request.url)
        return await transport.handle_async_request(request)
"#,
    );

    // 5. Transports: base + default (`httpcore.ConnectionPool` external attr!) + mock + wsgi + asgi (nested `send`)
    write_test_file(
        &tmp,
        "httpx/_transports/__init__.py",
        "",
    );
    write_test_file(
        &tmp,
        "httpx/_transports/base.py",
        r#"from .._models import Request, Response

class BaseTransport:
    def handle_request(self, request: Request) -> Response:
        raise NotImplementedError()

class AsyncBaseTransport:
    async def handle_async_request(self, request: Request) -> Response:
        raise NotImplementedError()
"#,
    );
    write_test_file(
        &tmp,
        "httpx/_transports/default.py",
        r#"import httpcore
from .._models import Request, Response
from .base import BaseTransport

class HTTPTransport(BaseTransport):
    def __init__(self) -> None:
        self._pool = httpcore.ConnectionPool()

    def handle_request(self, request: Request) -> Response:
        # External package call on `httpcore.ConnectionPool` must NOT link to `BaseTransport.handle_request`!
        raw = self._pool.handle_request(request)
        return Response(raw)
"#,
    );
    write_test_file(
        &tmp,
        "httpx/_transports/mock.py",
        r#"from .._models import Request, Response
from .base import AsyncBaseTransport, BaseTransport

class MockTransport(AsyncBaseTransport, BaseTransport):
    def handle_request(self, request: Request) -> Response:
        return Response(b"mock")

    async def handle_async_request(self, request: Request) -> Response:
        return Response(b"mock-async")
"#,
    );
    write_test_file(
        &tmp,
        "httpx/_transports/wsgi.py",
        r#"from .._models import Request, Response
from .base import BaseTransport

class WSGITransport(BaseTransport):
    def handle_request(self, request: Request) -> Response:
        return Response(b"wsgi")
"#,
    );
    write_test_file(
        &tmp,
        "httpx/_transports/asgi.py",
        r#"from .._models import Request, Response
from .base import AsyncBaseTransport

class ASGITransport(AsyncBaseTransport):
    async def handle_async_request(self, request: Request) -> Response:
        async def send(message: dict) -> None:
            pass
        return Response(b"asgi")
"#,
    );

    // 6. Auth & status codes & URLPattern: nested helper `digest`, dunders `__lt__`/`__new__`, `IntEnum`
    write_test_file(
        &tmp,
        "httpx/_auth.py",
        r#"class DigestAuth:
    def __init__(self, username: str, password: str) -> None:
        self.username = username
        self.password = password

    def _build_auth_header(self, nonce: str) -> str:
        def digest(val: bytes) -> str:
            return val.hex()
        return digest(nonce.encode("utf-8"))
"#,
    );
    write_test_file(
        &tmp,
        "httpx/_status_codes.py",
        r#"from enum import IntEnum

class codes(IntEnum):
    OK = 200

    def __new__(cls, value: int, phrase: str = ""):
        obj = int.__new__(cls, value)
        obj._value_ = value
        return obj

class URLPattern:
    def __init__(self, pattern: str) -> None:
        self.pattern = pattern

    def __lt__(self, other: "URLPattern") -> bool:
        return self.pattern < other.pattern

def truly_dead_python_helper() -> int:
    return 42
"#,
    );

    // 7. Markdown with `#` Python comments inside fenced code block
    write_test_file(
        &tmp,
        "docs/timeouts.md",
        r#"# Timeouts

Configure timeouts carefully.

```python
# Using the top-level API:
httpx.get("https://example.org", timeout=10.0)
```

## Fine-grained configuration

Use `httpx.Timeout(...)`.
"#,
    );

    // 8. Tests calling via package re-export (`import httpx; httpx.get(...)`), `with httpx.Client() as client:`, `@property` reads
    write_test_file(
        &tmp,
        "tests/test_api.py",
        r#"import httpx

def test_top_level_get():
    resp = httpx.get("https://example.org")
    assert resp.text == "ok"

def test_client_with_and_properties():
    with httpx.Client() as client:
        client.timeout = 10.0
        assert not client.is_closed
        r = client.stream("GET", "https://example.org")
        assert r.text == "ok"
    assert client.is_closed

async def test_async_client_stream():
    async with httpx.AsyncClient() as aclient:
        await aclient.stream("GET", "https://example.org")

def test_plain_attr_is_closed_on_untyped_response(exc, pickle_response):
    assert exc.response.is_closed
    assert pickle_response.is_closed
"#,
    );

    // A: Package re-export `import httpx; httpx.get(...)` MUST resolve to `httpx/_api.py:get`!
    let imp_get = ripgraph::run_impact(
        tmp.path(),
        "httpx/_api.py:get",
        None,
        2,
        3000,
        0,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_get.contains("tests/test_api.py"),
        "Expected `httpx.get(...)` via `__init__.py` star re-export to link to `_api.py:get`:\n{}",
        imp_get
    );

    // B: `cycles --level file` must report ZERO fake cycles despite `if TYPE_CHECKING:` and lazy in-function imports!
    let file_cyc = ripgraph::run_cycles(tmp.path(), "file", OutputFormat::Xml, false).unwrap();
    assert!(
        file_cyc.contains("count=\"0\""),
        "Expected zero Python file cycles (TYPE_CHECKING + lazy imports ignored):\n{}",
        file_cyc
    );

    // C: `@property` reads (`client.is_closed`, `self.base_url` with `@base_url.setter`, and `resp.text`)
    //    MUST register as callers, while untyped plain attributes (`exc.response.is_closed`, `pickle_response.is_closed`)
    //    must NOT falsely link to `BaseClient::is_closed`!
    let imp_closed = ripgraph::run_impact(
        tmp.path(),
        "BaseClient::is_closed",
        None,
        2,
        3000,
        0,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    let closed_callers = imp_closed
        .split("<all_caller_files")
        .nth(1)
        .and_then(|s| s.split("</all_caller_files>").next())
        .unwrap_or("");
    assert!(
        closed_callers.contains("test_client_with_and_properties")
            && !closed_callers.contains("test_plain_attr_is_closed_on_untyped_response"),
        "Expected typed `client.is_closed` to link to `BaseClient::is_closed` while untyped plain attrs do NOT:\n{}",
        imp_closed
    );
    let imp_base_url = ripgraph::run_impact(
        tmp.path(),
        "BaseClient::base_url",
        None,
        2,
        3000,
        0,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_base_url.contains("BaseClient::_merge_url"),
        "Expected `self.base_url` read inside class (even with `@base_url.setter`) to link to `@property BaseClient::base_url`:\n{}",
        imp_base_url
    );
    let imp_text = ripgraph::run_impact(
        tmp.path(),
        "Response::text",
        None,
        2,
        3000,
        0,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_text.contains("tests/test_api.py"),
        "Expected `resp.text` property reads to link to `Response::text`:\n{}",
        imp_text
    );

    // D: `with Client() as client:` resolves strictly to `Client::stream`, NOT `AsyncClient::stream`!
    let imp_sync_stream = ripgraph::run_impact(
        tmp.path(),
        "Client::stream",
        None,
        2,
        3000,
        0,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_sync_stream.contains("httpx/_api.py") && imp_sync_stream.contains("tests/test_api.py"),
        "Expected `with Client() as client: client.stream(...)` to link to `Client::stream`:\n{}",
        imp_sync_stream
    );
    let imp_async_stream = ripgraph::run_impact(
        tmp.path(),
        "AsyncClient::stream",
        None,
        2,
        3000,
        0,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        !imp_async_stream.contains("httpx/_api.py")
            && imp_async_stream.contains("test_async_client_stream"),
        "Expected `with Client() as client:` in `_api.py` NOT to guess `AsyncClient::stream`:\n{}",
        imp_async_stream
    );

    // E: External attr `self._pool = httpcore.ConnectionPool(); self._pool.handle_request(...)`
    //    must NOT falsely link to `BaseTransport::handle_request`!
    let imp_base_handle = ripgraph::run_impact(
        tmp.path(),
        "BaseTransport::handle_request",
        None,
        2,
        3000,
        0,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    let callers_section = imp_base_handle
        .split("<all_caller_files")
        .nth(1)
        .and_then(|s| s.split("</all_caller_files>").next())
        .unwrap_or("");
    assert!(
        imp_base_handle.contains("prod_hop1=\"1\"")
            && callers_section.contains("_send_single_request")
            && !callers_section.contains("httpx/_transports/default.py"),
        "Expected `self._pool.handle_request` (httpcore.ConnectionPool) NOT to link to `BaseTransport::handle_request`:\n{}",
        imp_base_handle
    );

    // F: Polymorphic subclass overrides (`MockTransport::handle_request`, `WSGITransport::handle_request`)
    //    MUST receive `Client::_send_single_request` as a caller!
    let imp_mock = ripgraph::run_impact(
        tmp.path(),
        "MockTransport::handle_request",
        None,
        2,
        3000,
        0,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_mock.contains("_send_single_request"),
        "Expected polymorphic base call to propagate to `MockTransport::handle_request`:\n{}",
        imp_mock
    );
    let imp_wsgi = ripgraph::run_impact(
        tmp.path(),
        "WSGITransport::handle_request",
        None,
        2,
        3000,
        0,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_wsgi.contains("_send_single_request"),
        "Expected polymorphic base call to propagate to `WSGITransport::handle_request`:\n{}",
        imp_wsgi
    );
    let imp_asgi = ripgraph::run_impact(
        tmp.path(),
        "ASGITransport::handle_async_request",
        None,
        2,
        3000,
        0,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_asgi.contains("_send_single_request"),
        "Expected async polymorphic base call (`transport = self._transport_for_url(...)`) to propagate to `ASGITransport::handle_async_request`:\n{}",
        imp_asgi
    );

    // Query ranking: `"digest auth"` must rank `DigestAuth` class above nested helper `digest`!
    let q_digest = ripgraph::run_query(
        tmp.path(),
        "digest auth",
        2500,
        2,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    let pos_class = q_digest.find("name=\"DigestAuth\"").unwrap_or(usize::MAX);
    let pos_nested = q_digest
        .find("name=\"DigestAuth::_build_auth_header::digest\"")
        .unwrap_or(usize::MAX);
    assert!(
        pos_class < pos_nested,
        "Expected `DigestAuth` to rank ahead of nested helper `digest` for `digest auth`:\n{}",
        q_digest
    );

    // G: `dead` excludes dunders (`__lt__`, `__new__`), stdlib adapter hooks (`add_unredirected_header`),
    //    and nested functions are `kind="function"` (not `method`) and `exported="false"`!
    let dead_xml = ripgraph::run_dead_with_limit(
        tmp.path(),
        None,
        true,
        None,
        0,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        dead_xml.contains("truly_dead_python_helper")
            && !dead_xml.contains("__lt__")
            && !dead_xml.contains("__new__")
            && !dead_xml.contains("add_unredirected_header")
            && !dead_xml.contains("Response::request (setter)")
            && dead_xml.contains("BaseClient::timeout (setter)"),
        "Expected `dead` to report real unused helper, distinguish `(setter)`, exclude prod-called `Response::request` setter, and skip Python dunders/urllib hooks:\n{}",
        dead_xml
    );

    let find_send = ripgraph::run_find(
        tmp.path(),
        &ripgraph::graph::FindFilter {
            kind: None,
            path_prefix: Some("httpx/_transports/asgi.py"),
            name_contains: Some("send"),
            min_callers: None,
            max_callers: None,
            exported_only: false,
            unused_only: false,
            include_tests: false,
            limit: 50,
        },
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        find_send.contains("ASGITransport::handle_async_request::send")
            && !find_send.contains("kind=\"method\" name=\"ASGITransport::handle_async_request::send\""),
        "Expected nested `send` to be `kind=\"function\"`, not `method`:\n{}",
        find_send
    );
    // Verify nested function `exported=false` directly via GraphStore
    let store = ripgraph::store::GraphStore::open(tmp.path()).unwrap();
    let all_syms = store.all_symbols().unwrap();
    let nested_send = all_syms
        .iter()
        .find(|s| s.qualified_name == "ASGITransport::handle_async_request::send")
        .expect("nested send symbol must exist");
    assert_eq!(nested_send.kind, ripgraph::model::SymbolKind::Function);
    assert!(!nested_send.exported, "nested Python function must have exported=false");

    // Verify `impact file:line` targets a `@<name>.setter` directly by line number
    let req_setter = all_syms
        .iter()
        .find(|s| s.qualified_name == "Response::request" && s.signature.starts_with("@setter "))
        .expect("Response::request setter must exist");
    let imp_setter_by_line = ripgraph::run_impact(
        tmp.path(),
        &format!("httpx/_models.py:{}", req_setter.start_line),
        None,
        2,
        3000,
        0,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_setter_by_line.contains("@request.setter")
            && imp_setter_by_line.contains("_send_single_request"),
        "Expected `impact file:line` to target `@request.setter` directly and show its caller:\n{}",
        imp_setter_by_line
    );

    // H: Markdown code-fence `# Using the top-level API:` must NOT become a Heading symbol!
    assert!(
        !all_syms
            .iter()
            .any(|s| s.name.contains("Using the top-level API")),
        "Markdown comment inside ```python code fence must NOT be parsed as a Heading symbol!"
    );
    assert!(
        all_syms.iter().any(|s| s.name == "Timeouts" && s.kind == ripgraph::model::SymbolKind::Heading)
            && all_syms.iter().any(|s| s.name == "Fine-grained configuration" && s.kind == ripgraph::model::SymbolKind::Heading),
        "Real Markdown headings outside code fences must still be indexed"
    );
}

#[test]
fn v0123_python_pydantic_field_review_type_checking_getattr_overloads_overrides_decorators_getattr_dead_and_exact_query() {
    let tmp = TempDir::new().unwrap();

    // 1. Package barrel exporting via BOTH `if TYPE_CHECKING:` AND `_dynamic_imports` + `__getattr__`
    write_test_file(
        &tmp,
        "pydantic/__init__.py",
        r#"import typing

if typing.TYPE_CHECKING:
    from .main import BaseModel, create_model
    from .root_model import RootModel
    from .decorators import plain_deco

_dynamic_imports: 'dict[str, tuple[str, str]]' = {
    'BaseModel': (__spec__.parent, '.main'),
    'create_model': (__spec__.parent, '.main'),
    'RootModel': (__spec__.parent, '.root_model'),
    'plain_deco': (__spec__.parent, '.decorators'),
}

def __getattr__(attr_name: str):
    return None
"#,
    );

    // Pure PEP 562 `__getattr__` package WITHOUT any `if TYPE_CHECKING:` block (Finding 5 repro)
    write_test_file(
        &tmp,
        "lazy/__init__.py",
        r#"_LAZY_EXPORTS = {
    'make': '.impl',
    'LazyBase': '.impl',
}

def __getattr__(name: str):
    return None
"#,
    );
    write_test_file(
        &tmp,
        "lazy/impl.py",
        r#"class LazyBase:
    pass

def make(x: int) -> int:
    return x + 1
"#,
    );

    // 2. `pydantic/main.py`: `BaseModel` + `@overload` stubs for `create_model` (Finding 2)
    write_test_file(
        &tmp,
        "pydantic/main.py",
        r#"from typing import Any, overload

class BaseModel:
    @classmethod
    def model_validate(cls, obj: Any) -> "BaseModel":
        return cls()

    def model_dump(self) -> dict[str, Any]:
        return {}

@overload
def create_model(model_name: str) -> type[BaseModel]: ...

@overload
def create_model(model_name: str, *, base: type[BaseModel]) -> type[BaseModel]: ...

def create_model(model_name: str, *, base: type[BaseModel] = BaseModel) -> type[BaseModel]:
    return base
"#,
    );

    // 3. `pydantic/root_model.py`: `RootModel(BaseModel)` overriding `model_dump` (Finding 3)
    //    plus an `if TYPE_CHECKING:` typing-only stub (searchable via `find`, ignored by calls & `dead`).
    write_test_file(
        &tmp,
        "pydantic/root_model.py",
        r#"import typing
from .main import BaseModel

class RootModel(BaseModel):
    def model_dump(self) -> dict:
        return {"root": True}

    if typing.TYPE_CHECKING:
        def model_dump_stub(self) -> dict: ...
"#,
    );

    // 4. `pydantic/decorators.py`: bare decorators `@plain_deco` and `@deco.wrapper` (Finding 4)
    write_test_file(
        &tmp,
        "pydantic/decorators.py",
        r#"def plain_deco(fn):
    return fn

def wrapper(fn):
    return fn
"#,
    );

    // 5. `pydantic/json_schema.py`: multi-line + nested-quote dynamic `getattr(self, ...)` dispatch (Finding 6)
    write_test_file(
        &tmp,
        "pydantic/json_schema.py",
        r#"class GenerateJsonSchema:
    def generate_inner(self, schema: dict) -> dict:
        handler = getattr(
            self,
            f"{schema['type']}_schema",
        )
        return handler()

    def str_schema(self) -> dict:
        return {"type": "string"}

    def int_schema(self) -> dict:
        return {"type": "integer"}

    def genuinely_dead_helper(self) -> None:
        pass
"#,
    );

    // Round 2 Repro A (`other/models.py`): `import lazy` + local `class Base` + `class Thing(Base)`
    // Bare `Base` MUST link to local `other/models.py:Base`, NEVER `lazy/impl.py:Base`!
    write_test_file(
        &tmp,
        "lazy/main.py",
        r#"class Base:
    def dump(self) -> str:
        return "lazy-base"
"#,
    );
    write_test_file(
        &tmp,
        "tc/base.py",
        r#"class Model:
    def dump(self) -> str:
        return "unrelated-tc-model"
"#,
    );
    write_test_file(
        &tmp,
        "other/models.py",
        r#"import lazy

class Base:
    pass

class Thing(Base):
    pass
"#,
    );
    // Round 2 Repro B (`use_lazy.py`): defines `class Model(Base)`, calls `m = Model(); m.dump()`
    // MUST link to `lazy/main.py:Base.dump`, NEVER to `tc/base.py:Model.dump`!
    write_test_file(
        &tmp,
        "use_lazy.py",
        r#"from lazy.main import Base

class Model(Base):
    pass

def run_use_lazy():
    m = Model()
    return m.dump()
"#,
    );
    // Round 2 Repro C: `tests/test_root.py` defines `class Model(RootModel)` while `tests/test_main.py`
    // defines `class Model(BaseModel)` with `self.model_dump()` — they MUST NOT cross-wire!
    write_test_file(
        &tmp,
        "tests/test_root.py",
        r#"from pydantic import RootModel

def test_root():
    class Model(RootModel):
        pass
    r = Model()
    r.model_dump()
"#,
    );

    // 6. Competing Rust crate (`pydantic-core`) with `ModelValidator::validate` (Finding 7)
    write_test_file(
        &tmp,
        "pydantic-core/src/validators/model.rs",
        r#"pub struct ModelValidator;
impl ModelValidator {
    /// Validate a model payload using model validate logic for model validation.
    pub fn validate(&self) -> bool {
        let model = true;
        model
    }
}
"#,
    );

    // 7. Competing vendored `BaseModel` copies in tests/benchmarks/corpus (Finding 1)
    for idx in 1..=4 {
        write_test_file(
            &tmp,
            &format!("tests/benchmarks/corpus/sdk_{}/models.py", idx),
            "class BaseModel:\n    def model_dump(self):\n        return {}\n",
        );
    }

    // 8. Production consumer using bare decorators, lazy package namespace calls & inheritance
    write_test_file(
        &tmp,
        "app/usage.py",
        r#"import lazy
import pydantic
from pydantic import BaseModel, create_model, plain_deco
from pydantic import decorators as deco

class UserModel(pydantic.BaseModel):
    pass

class LazyChild(lazy.LazyBase):
    pass

@plain_deco
def decorated_one():
    return lazy.make(1)

@deco.wrapper
def decorated_two():
    return create_model("Dyn")

def run_direct():
    u = UserModel()
    return u.model_dump()
"#,
    );

    // 9. Tests with multiple nested `class Model(BaseModel)` inside separate test functions (Finding 1 & 3)
    write_test_file(
        &tmp,
        "tests/test_main.py",
        r#"from pydantic import BaseModel, create_model

def test_one():
    class Model(BaseModel):
        pass
    m = Model()
    m.model_dump()
    create_model("M1")

def test_two():
    class Model(BaseModel):
        pass
    m = Model()
    m.model_dump()
    create_model("M2")

def test_generics():
    class InnerModel(BaseModel):
        pass
    ConcreteInner = InnerModel[int, float]
    ConcreteInner().model_dump()
    InnerModel[list[int]]().model_dump()

def test_annotated_and_bound_typevar():
    from typing import Annotated, TypeVar
    class ErrorDetails(BaseModel):
        pass
    ErrorDataT = TypeVar('ErrorDataT', bound=ErrorDetails)
    class SampleError:
        details: ErrorDataT
    class LocalModel(BaseModel):
        pass
    AnnotatedModel = Annotated[LocalModel, "meta"]
    AnnotatedModel(one=1).model_dump()
    err = SampleError()
    err.details.model_dump()
"#,
    );

    // Finding 1 & 5: `BaseModel` impact links `UserModel(pydantic.BaseModel)` AND both nested `Model(BaseModel)` tests,
    // without creating fake `cycles`!
    let imp_bm = ripgraph::run_impact(
        tmp.path(),
        "pydantic/main.py:BaseModel",
        None,
        2,
        3000,
        0,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_bm.contains("app/usage.py")
            && imp_bm.contains("tests/test_main.py")
            && imp_bm.contains("test_one::Model")
            && imp_bm.contains("test_two::Model"),
        "Expected `BaseModel` impact to link `pydantic.BaseModel` and both nested test subclasses:\n{}",
        imp_bm
    );
    let cyc = ripgraph::run_cycles(tmp.path(), "file", OutputFormat::Xml, false).unwrap();
    assert!(
        cyc.contains("count=\"0\""),
        "Expected zero file cycles despite `if TYPE_CHECKING:` and `_dynamic_imports`:\n{}",
        cyc
    );

    // Finding 5: Pure `__getattr__` package (`lazy.make(...)` and `class LazyChild(lazy.LazyBase)`)
    let imp_lazy_make = ripgraph::run_impact(
        tmp.path(),
        "lazy/impl.py:make",
        None,
        2,
        3000,
        0,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_lazy_make.contains("app/usage.py"),
        "Expected `lazy.make(...)` via PEP 562 `__getattr__` table to resolve:\n{}",
        imp_lazy_make
    );
    let imp_lazy_base = ripgraph::run_impact(
        tmp.path(),
        "lazy/impl.py:LazyBase",
        None,
        2,
        3000,
        0,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_lazy_base.contains("app/usage.py") && imp_lazy_base.contains("LazyChild"),
        "Expected `class LazyChild(lazy.LazyBase)` via PEP 562 `__getattr__` table to resolve:\n{}",
        imp_lazy_base
    );

    // Finding 2: `@overload` stubs must NOT duplicate `create_model` or block its calls!
    let imp_create = ripgraph::run_impact(
        tmp.path(),
        "pydantic/main.py:create_model",
        None,
        2,
        3000,
        0,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_create.contains("app/usage.py")
            && imp_create.contains("tests/test_main.py")
            && imp_create.contains("prod_hop1=\"1\""),
        "Expected `create_model` (with 2 `@overload` stubs) to resolve all prod and test calls:\n{}",
        imp_create
    );

    // Finding 3 + Round 2 Repro C: `UserModel(BaseModel).model_dump()` and `test_main.py`'s `Model(BaseModel).model_dump()`
    // must link to `BaseModel::model_dump`, NOT sibling `RootModel::model_dump` (which should ONLY get `test_root.py`)!
    let imp_root_dump = ripgraph::run_impact(
        tmp.path(),
        "RootModel::model_dump",
        None,
        2,
        3000,
        0,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_root_dump.contains("prod_hop1=\"0\"")
            && imp_root_dump.contains("tests/test_root.py")
            && !imp_root_dump.contains("tests/test_main.py")
            && !imp_root_dump.contains("app/usage.py"),
        "Expected `RootModel::model_dump` to ONLY get `test_root.py` (never `test_main.py` or `app/usage.py`):\n{}",
        imp_root_dump
    );

    // Round 2 Repro A: `other/models.py` local `Base` MUST get `Thing(Base)`, NOT `lazy`!
    let imp_local_base = ripgraph::run_impact(
        tmp.path(),
        "other/models.py:Base",
        None,
        2,
        3000,
        0,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_local_base.contains("other/models.py") && imp_local_base.contains("Thing"),
        "Expected `class Thing(Base)` in `other/models.py` to inherit from same-file `Base`:\n{}",
        imp_local_base
    );

    // Round 2 Repro B: `use_lazy.py` `class Model(Base); m = Model(); m.dump()` MUST link to
    // `lazy/main.py:Base::dump` and NEVER to `tc/base.py:Model::dump`!
    let imp_tc_dump = ripgraph::run_impact(
        tmp.path(),
        "tc/base.py:Model::dump",
        None,
        2,
        3000,
        0,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        !imp_tc_dump.contains("use_lazy.py"),
        "Expected `use_lazy.py` `Model(Base).dump()` NOT to link to unrelated `tc/base.py:Model::dump`:\n{}",
        imp_tc_dump
    );
    let imp_lazy_dump = ripgraph::run_impact(
        tmp.path(),
        "lazy/main.py:Base::dump",
        None,
        2,
        3000,
        0,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_lazy_dump.contains("use_lazy.py"),
        "Expected `use_lazy.py` `Model(Base).dump()` to link to inherited `lazy/main.py:Base::dump`:\n{}",
        imp_lazy_dump
    );
    let imp_base_dump = ripgraph::run_impact(
        tmp.path(),
        "BaseModel::model_dump",
        None,
        2,
        3000,
        0,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_base_dump.contains("app/usage.py")
            && imp_base_dump.contains("tests/test_main.py")
            && imp_base_dump.contains("test_generics")
            && imp_base_dump.contains("test_annotated_and_bound_typevar"),
        "Expected `BaseModel::model_dump` to get `UserModel`, `Model`, generic subscript/alias, `Annotated[Model, ...]`, and bounded `TypeVar` callers:\n{}",
        imp_base_dump
    );

    // `if TYPE_CHECKING:` method stub is still findable via `find` (not dropped) and skipped in `dead`!
    let find_tc_stub = ripgraph::run_find(
        tmp.path(),
        &ripgraph::graph::FindFilter {
            kind: None,
            path_prefix: Some("pydantic/root_model.py"),
            name_contains: Some("model_dump_stub"),
            min_callers: None,
            max_callers: None,
            exported_only: false,
            unused_only: false,
            include_tests: false,
            limit: 10,
        },
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        find_tc_stub.contains("RootModel::model_dump_stub"),
        "Expected `if TYPE_CHECKING:` method stub to remain searchable via `find`:\n{}",
        find_tc_stub
    );
    let dead_root = ripgraph::run_dead_with_limit(
        tmp.path(),
        Some("pydantic/root_model.py"),
        true,
        None,
        0,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        !dead_root.contains("model_dump_stub"),
        "Expected `if TYPE_CHECKING:` method stub NOT to be flagged by `dead`:\n{}",
        dead_root
    );

    // Finding 4: Bare decorators `@plain_deco` and `@deco.wrapper` must count as callers!
    let imp_plain = ripgraph::run_impact(
        tmp.path(),
        "pydantic/decorators.py:plain_deco",
        None,
        2,
        3000,
        0,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_plain.contains("app/usage.py"),
        "Expected bare `@plain_deco` decorator to count as a caller:\n{}",
        imp_plain
    );
    let imp_wrapper = ripgraph::run_impact(
        tmp.path(),
        "pydantic/decorators.py:wrapper",
        None,
        2,
        3000,
        0,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_wrapper.contains("app/usage.py"),
        "Expected dotted `@deco.wrapper` decorator to count as a caller:\n{}",
        imp_wrapper
    );

    // Finding 6: `dead` must exclude `*_schema` methods dispatched via `getattr(self, f'{schema_type}_schema')`
    // while still reporting `genuinely_dead_non_schema`!
    let dead_xml = ripgraph::run_dead_with_limit(
        tmp.path(),
        Some("pydantic/json_schema.py"),
        true,
        None,
        0,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        dead_xml.contains("genuinely_dead_helper")
            && !dead_xml.contains("str_schema")
            && !dead_xml.contains("int_schema"),
        "Expected `dead` to exclude `getattr(self, f'..._schema')` methods and keep truly dead ones:\n{}",
        dead_xml
    );

    // Finding 7: Exact-name queries (`BaseModel.model_validate`, `model_validate`, `model_dump`)
    // must put Python `BaseModel::model_validate` / `BaseModel::model_dump` FIRST ahead of Rust `validate` / `RootModel`!
    let q_dotted = ripgraph::run_query(
        tmp.path(),
        "BaseModel.model_validate",
        2500,
        2,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    let pos_bm_val = q_dotted.find("name=\"BaseModel::model_validate\"").unwrap_or(usize::MAX);
    let pos_rs_val = q_dotted.find("name=\"ModelValidator::validate\"").unwrap_or(usize::MAX);
    assert!(
        pos_bm_val < pos_rs_val,
        "Expected `BaseModel.model_validate` query to rank `BaseModel::model_validate` ahead of Rust `validate`:\n{}",
        q_dotted
    );
    let q_bare = ripgraph::run_query(
        tmp.path(),
        "model_validate",
        2500,
        2,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    let pos_bm_val2 = q_bare.find("name=\"BaseModel::model_validate\"").unwrap_or(usize::MAX);
    let pos_rs_val2 = q_bare.find("name=\"ModelValidator::validate\"").unwrap_or(usize::MAX);
    assert!(
        pos_bm_val2 < pos_rs_val2,
        "Expected `model_validate` query to rank `BaseModel::model_validate` ahead of Rust `validate`:\n{}",
        q_bare
    );
    let q_dump = ripgraph::run_query(
        tmp.path(),
        "model_dump",
        2500,
        2,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    let pos_bm_dump = q_dump.find("name=\"BaseModel::model_dump\"").unwrap_or(usize::MAX);
    let pos_rm_dump = q_dump.find("name=\"RootModel::model_dump\"").unwrap_or(usize::MAX);
    assert!(
        pos_bm_dump < pos_rm_dump,
        "Expected `model_dump` query to rank `BaseModel::model_dump` ahead of `RootModel::model_dump`:\n{}",
        q_dump
    );
}

#[test]
fn v0123_python_rich_field_review_print_dunder_call_external_test_only_and_typevar_alias() {
    let tmp = TempDir::new().unwrap();

    // 1. `rich/__init__.py` exporting `print` + `rich/console.py` defining `Console.print`
    write_test_file(
        &tmp,
        "rich/__init__.py",
        r#"from .console import Console

def print(*objects) -> None:
    console = Console()
    console.print(*objects)
"#,
    );
    write_test_file(
        &tmp,
        "rich/console.py",
        r#"class Console:
    def print(self, *objects) -> None:
        pass
"#,
    );

    // 2. `rich/highlighter.py` + `rich/json.py` + `rich/layout.py`: `__call__` on instances,
    //    conditional constructor `JSONHighlighter() if highlight else NullHighlighter()`, and `self.highlighter(title)`!
    write_test_file(
        &tmp,
        "rich/highlighter.py",
        r#"class Highlighter:
    def __call__(self, text: str) -> str:
        return self.highlight(text)

    def highlight(self, text: str) -> str:
        return text

class JSONHighlighter(Highlighter):
    def highlight(self, text: str) -> str:
        return text

class NullHighlighter(Highlighter):
    pass
"#,
    );
    write_test_file(
        &tmp,
        "rich/json.py",
        r#"from .highlighter import JSONHighlighter, NullHighlighter

def render_json(raw: str, highlight: bool = True) -> str:
    highlighter = JSONHighlighter() if highlight else NullHighlighter()
    return highlighter(raw)
"#,
    );
    write_test_file(
        &tmp,
        "rich/layout.py",
        r#"from .highlighter import JSONHighlighter

class Layout:
    def __init__(self) -> None:
        self.highlighter = JSONHighlighter()

    def render_title(self, title: str) -> str:
        return self.highlighter(title)
"#,
    );
    write_test_file(
        &tmp,
        "rich/traceback.py",
        r#"from .highlighter import JSONHighlighter

class Traceback:
    def render(self, text: str) -> str:
        highlighter = JSONHighlighter()
        def render_stack(s: str) -> str:
            return highlighter(s)
        return render_stack(text)
"#,
    );
    write_test_file(
        &tmp,
        "rich/_inspect.py",
        r#"from .highlighter import JSONHighlighter

class Inspect:
    def __init__(self) -> None:
        self.highlighter = JSONHighlighter()

    def render(self, doc: str) -> str:
        highlighter = self.highlighter
        return highlighter(doc)
"#,
    );
    write_test_file(
        &tmp,
        "rich/pretty.py",
        r#"from typing import Optional
from .highlighter import JSONHighlighter

class Pretty:
    def __init__(self, highlighter: Optional[object] = None) -> None:
        self.highlighter = highlighter or JSONHighlighter()

    def render(self, val: str) -> str:
        return self.highlighter(val)
"#,
    );
    write_test_file(
        &tmp,
        "rich/align.py",
        r#"from .highlighter import JSONHighlighter

if __name__ == "__main__":
    top = JSONHighlighter()
    top("aligned")
"#,
    );
    write_test_file(
        &tmp,
        "rich/console_alias.py",
        r#"from typing import Callable, Optional
from .highlighter import Highlighter

HighlighterType = Callable[[str], str]

def append_text(s: str) -> str:
    return s

def render_with_alias(text: str, _highlighter: Optional[HighlighterType] = None) -> str:
    if _highlighter is not None:
        out = _highlighter(text)
        return append_text(_highlighter(str(out)))
    return text
"#,
    );
    write_test_file(
        &tmp,
        "rich/short_cls.py",
        r#"class H:
    def __call__(self, x: int) -> int:
        return x + 1

class Holder:
    def __init__(self) -> None:
        self.h = H()

    def run(self) -> int:
        return self.h(3)
"#,
    );

    // 3. External-interface classes (`NullFile(IO[str])`, `FileProxy(io.TextIOBase)`,
    //    `Headers(MutableMapping)` with both interface `copy` and custom `encoding` setter,
    //    `HTTPError(Exception)` with custom `request` method), plus `Style.on` and aliased `TypingExtensionsTypeVar`
    write_test_file(
        &tmp,
        "rich/_null_file.py",
        r#"from typing import IO, MutableMapping

class NullFile(IO[str]):
    def close(self) -> None:
        pass

    def flush(self) -> None:
        pass

class Headers(MutableMapping[str, str]):
    def copy(self) -> "Headers":
        return self

    @property
    def encoding(self) -> str:
        return "utf-8"

    @encoding.setter
    def encoding(self, value: str) -> None:
        self._encoding = value

class HTTPError(Exception):
    def request(self) -> str:
        return "req"
"#,
    );
    write_test_file(
        &tmp,
        "rich/file_proxy.py",
        r#"import io

class FileProxy(io.TextIOBase):
    def write(self, text: str) -> int:
        return len(text)

    def isatty(self) -> bool:
        return False
"#,
    );
    write_test_file(
        &tmp,
        "rich/style.py",
        r#"class Style:
    def on(self) -> "Style":
        return self
"#,
    );

    write_test_file(
        &tmp,
        "tests/test_rich.py",
        r#"import rich
from rich.console import Console
from rich._null_file import NullFile, Headers, HTTPError
from rich.file_proxy import FileProxy
from rich.style import Style
from typing_extensions import TypeVar as TypingExtensionsTypeVar

def test_console_print():
    c = Console()
    c.print("hello")
    rich.print("world")
    print("builtin noise should NOT link to Console.print or rich.print")

def test_external_io_and_style():
    nf = NullFile()
    nf.close()
    nf.flush()
    fp = FileProxy()
    fp.write("hi")
    fp.isatty()
    h = Headers()
    h.copy()
    h.encoding = "ascii"
    err = HTTPError()
    err.request()
    s = Style()
    s.on()

def test_aliased_bound_typevar():
    class BaseDetail:
        def dump_detail(self) -> str:
            return "ok"
    DataT = TypingExtensionsTypeVar("DataT", bound=BaseDetail)
    class Wrapper:
        details: DataT
    w = Wrapper()
    w.details.dump_detail()
"#,
    );

    // Finding 1: `Console.print` gets BOTH prod (`rich/__init__.py`) and test (`tests/test_rich.py`) callers,
    // and `rich.print` gets `tests/test_rich.py`, while bare builtin `print(...)` does NOT pollute!
    let imp_con_print = ripgraph::run_impact(
        tmp.path(),
        "Console::print",
        None,
        2,
        3000,
        0,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_con_print.contains("rich/__init__.py")
            && imp_con_print.contains("tests/test_rich.py")
            && imp_con_print.contains("prod_hop1=\"1\"")
            && imp_con_print.contains("test_hop1=\"1\""),
        "Expected `Console::print` to link `console.print(...)` and `c.print(...)` without builtin noise:\n{}",
        imp_con_print
    );
    let imp_rich_print = ripgraph::run_impact(
        tmp.path(),
        "rich/__init__.py:print",
        None,
        2,
        3000,
        0,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_rich_print.contains("tests/test_rich.py") && imp_rich_print.contains("test_hop1=\"1\""),
        "Expected `rich.print(...)` to link to `rich/__init__.py:print`:\n{}",
        imp_rich_print
    );

    // Finding 2: All callable-instance `__call__` forms resolve (conditional, self.attr, closure,
    // local copy of self.attr, `or` expression, `if __name__ == "__main__":` top-level var)
    // AND ambiguous `HighlighterType` alias appears under `<unresolved_same_name>` (`coverage="partial"`)!
    let imp_dunder_call = ripgraph::run_impact(
        tmp.path(),
        "Highlighter::__call__",
        None,
        2,
        4000,
        0,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_dunder_call.contains("rich/json.py")
            && imp_dunder_call.contains("rich/layout.py")
            && imp_dunder_call.contains("rich/traceback.py")
            && imp_dunder_call.contains("rich/_inspect.py")
            && imp_dunder_call.contains("rich/pretty.py")
            && imp_dunder_call.contains("rich/align.py")
            && imp_dunder_call.contains("coverage=\"partial\"")
            && imp_dunder_call.contains("rich/console_alias.py")
            && imp_dunder_call.contains("L11")
            && imp_dunder_call.contains("L12"),
        "Expected all 6 callable-instance forms to resolve and BOTH ambiguous HighlighterType alias lines (incl. same-line sibling call) in unresolved:\n{}",
        imp_dunder_call
    );

    // One-letter class `H` with `__call__` (`self.h = H(); self.h(3)`) resolves cleanly!
    let imp_short_h = ripgraph::run_impact(
        tmp.path(),
        "H::__call__",
        None,
        2,
        3000,
        0,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_short_h.contains("rich/short_cls.py") && imp_short_h.contains("Holder::run"),
        "Expected 1-letter class `H::__call__` to resolve `self.h(3)`:\n{}",
        imp_short_h
    );

    // Finding 4 (narrowed): `dead` `test_only` excludes real external interface overrides
    // (`NullFile::close/flush`, `FileProxy::write/isatty`, `Headers::copy`)
    // while KEEPING custom methods on external subclasses (`Headers::encoding` setter, `HTTPError::request`, `Style::on`)!
    let dead_xml = ripgraph::run_dead_with_limit(
        tmp.path(),
        None,
        true,
        None,
        0,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        dead_xml.contains("Style::on")
            && dead_xml.contains("Headers::encoding")
            && dead_xml.contains("HTTPError::request")
            && !dead_xml.contains("Headers::copy")
            && !dead_xml.contains("NullFile::close")
            && !dead_xml.contains("NullFile::flush")
            && !dead_xml.contains("FileProxy::write")
            && !dead_xml.contains("FileProxy::isatty"),
        "Expected narrowed `dead` test_only to skip only base-defined interface overrides and keep custom methods:\n{}",
        dead_xml
    );

    // Pydantic leftover: aliased `TypingExtensionsTypeVar(..., bound=BaseDetail)` resolves `w.details.dump_detail()`!
    let imp_detail = ripgraph::run_impact(
        tmp.path(),
        "dump_detail",
        None,
        2,
        3000,
        0,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_detail.contains("tests/test_rich.py") && imp_detail.contains("test_aliased_bound_typevar"),
        "Expected aliased `TypingExtensionsTypeVar(..., bound=BaseDetail)` to resolve `w.details.dump_detail()`:\n{}",
        imp_detail
    );
}

#[test]
fn v0123_python_pyproject_source_roots_and_unresolved_import_guard() {
    let tmp = TempDir::new().unwrap();

    // 1. Maturin-style subpackage (`my-core/python/mycore`), initially WITHOUT `pyproject.toml`
    //    so we can verify that adding `pyproject.toml` triggers edge re-resolution automatically!
    write_test_file(&tmp, "my-core/python/mycore/__init__.py", "from . import schema\n");
    write_test_file(
        &tmp,
        "my-core/python/mycore/schema.py",
        r#"def int_schema() -> dict:
    return {"type": "int"}

def invalid_schema() -> dict:
    return {"type": "invalid"}
"#,
    );

    // 2. Setuptools-style subpackage (`setpkg/pyproject.toml` with `where` and `package-dir`)
    //    plus `cfgpkg/setup.cfg` (`[options.packages.find] where = py_cfg`) added later
    write_test_file(
        &tmp,
        "setpkg/pyproject.toml",
        r#"[tool.setuptools.packages.find]
where = ["py_where"]

[tool.setuptools.package-dir]
"" = "py_pkgdir"
"#,
    );
    write_test_file(&tmp, "setpkg/py_where/wherepkg/__init__.py", "");
    write_test_file(
        &tmp,
        "setpkg/py_where/wherepkg/ops.py",
        "def compute_where() -> int:\n    return 1\n",
    );
    write_test_file(&tmp, "setpkg/py_pkgdir/dirpkg/__init__.py", "");
    write_test_file(
        &tmp,
        "setpkg/py_pkgdir/dirpkg/ops.py",
        "def compute_dir() -> int:\n    return 2\n",
    );
    write_test_file(&tmp, "cfgpkg/py_cfg/cfgmod/__init__.py", "");
    write_test_file(
        &tmp,
        "cfgpkg/py_cfg/cfgmod/ops.py",
        "def compute_cfg() -> int:\n    return 3\n",
    );

    // 3. Unrelated same-named method & function that MUST NOT steal calls from mycore or unknown imports,
    //    plus `getattr(self, f'{key}_schema')` dispatch on `union_schema` (which ALSO has a direct test call!)
    write_test_file(
        &tmp,
        "flat/json_schema.py",
        r#"class GenerateJsonSchema:
    def dispatch(self, key: str) -> dict:
        fn = getattr(self, f'{key}_schema')
        return fn()

    def int_schema(self) -> dict:
        return {}

    def invalid_schema(self) -> dict:
        return {}

    def union_schema(self) -> dict:
        return {}
"#,
    );
    write_test_file(
        &tmp,
        "flat/fschema.py",
        "def ghost_only_fn() -> int:\n    return 42\n",
    );

    // 4. Production caller using maturin `mycore`, setuptools `wherepkg`/`dirpkg`/`cfgmod`, and an unresolved external module
    write_test_file(
        &tmp,
        "app/use_schemas.py",
        r#"from mycore import schema
from wherepkg import ops as wops
from dirpkg import ops as dops
from cfgmod import ops as cops
from missing_pkg import ghost_mod

def build_all():
    a = schema.int_schema()
    b = wops.compute_where()
    c = dops.compute_dir()
    e = cops.compute_cfg()
    d = ghost_mod.ghost_only_fn()
    return (a, b, c, d, e)
"#,
    );
    write_test_file(
        &tmp,
        "my-core/tests/test_schema.py",
        r#"from mycore import schema
from flat.json_schema import GenerateJsonSchema

def test_invalid():
    schema.invalid_schema()
    gen = GenerateJsonSchema()
    gen.union_schema()
"#,
    );

    // Step A: Index BEFORE adding `my-core/pyproject.toml` and `cfgpkg/setup.cfg` ->
    // `mycore/schema.py:int_schema` must stay honestly unresolved (0 callers, coverage="partial")!
    let imp_before = ripgraph::run_impact(
        tmp.path(),
        "my-core/python/mycore/schema.py:int_schema",
        None,
        2,
        3000,
        0,
        ClassifierBackend::None,
        OutputFormat::Xml,
        true,
    )
    .unwrap();
    assert!(
        imp_before.contains("prod_hop1=\"0\"") && imp_before.contains("coverage=\"partial\""),
        "Expected `mycore/schema.py:int_schema` to be unresolved before adding `pyproject.toml`:\n{}",
        imp_before
    );

    // Step B: Now add `my-core/pyproject.toml` AND `cfgpkg/setup.cfg` WITHOUT deleting `.ripgraph`!
    // Auto-sync (`auto_sync = true`) / `index_repo(..., false)` must detect the config change and re-resolve edges!
    write_test_file(
        &tmp,
        "my-core/pyproject.toml",
        r#"[tool.maturin]
python-source = "python"
"#,
    );
    write_test_file(
        &tmp,
        "cfgpkg/setup.cfg",
        r#"[options.packages.find]
where = py_cfg
"#,
    );

    // `mycore/schema.py:int_schema` now resolves `schema.int_schema()` automatically on next auto-sync!
    let imp_mycore_int = ripgraph::run_impact(
        tmp.path(),
        "my-core/python/mycore/schema.py:int_schema",
        None,
        2,
        3000,
        0,
        ClassifierBackend::None,
        OutputFormat::Xml,
        true,
    )
    .unwrap();
    assert!(
        imp_mycore_int.contains("app/use_schemas.py")
            && imp_mycore_int.contains("prod_hop1=\"1\""),
        "Expected adding `pyproject.toml` to auto-re-resolve `schema.int_schema()` without deleting .ripgraph:\n{}",
        imp_mycore_int
    );
    let imp_cfg = ripgraph::run_impact(
        tmp.path(),
        "compute_cfg",
        None,
        2,
        3000,
        0,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_cfg.contains("app/use_schemas.py") && imp_cfg.contains("prod_hop1=\"1\""),
        "Expected adding `setup.cfg` to auto-re-resolve `cops.compute_cfg()`:\n{}",
        imp_cfg
    );

    // `GenerateJsonSchema::int_schema` and `invalid_schema` must NOT receive `mycore`'s calls!
    let imp_gen_int = ripgraph::run_impact(
        tmp.path(),
        "GenerateJsonSchema::int_schema",
        None,
        2,
        3000,
        0,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_gen_int.contains("prod_hop1=\"0\"")
            && imp_gen_int.contains("test_hop1=\"0\"")
            && !imp_gen_int.contains("app/use_schemas.py"),
        "Expected `GenerateJsonSchema::int_schema` to have 0 callers:\n{}",
        imp_gen_int
    );

    // Setuptools `where` and `package-dir` resolve cleanly!
    let imp_where = ripgraph::run_impact(
        tmp.path(),
        "compute_where",
        None,
        2,
        3000,
        0,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_where.contains("app/use_schemas.py") && imp_where.contains("prod_hop1=\"1\""),
        "Expected setuptools `where` to resolve `wops.compute_where()`:\n{}",
        imp_where
    );
    let imp_dir = ripgraph::run_impact(
        tmp.path(),
        "compute_dir",
        None,
        2,
        3000,
        0,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_dir.contains("app/use_schemas.py") && imp_dir.contains("prod_hop1=\"1\""),
        "Expected setuptools `package-dir` to resolve `dops.compute_dir()`:\n{}",
        imp_dir
    );

    // Unresolved Python import `from missing_pkg import ghost_mod; ghost_mod.ghost_only_fn()`
    // MUST NOT link to `flat/fschema.py:ghost_only_fn`. The repo has no `missing_pkg`, so the call
    // cannot reach that function and leaves the answer `exact`.
    let imp_ghost = ripgraph::run_impact(
        tmp.path(),
        "flat/fschema.py:ghost_only_fn",
        None,
        2,
        3000,
        0,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_ghost.contains("prod_hop1=\"0\"")
            && imp_ghost.contains("coverage=\"exact\"")
            && !imp_ghost.contains("app/use_schemas.py"),
        "Expected the external module call `ghost_mod.ghost_only_fn()` not to reach `flat/fschema.py:ghost_only_fn`:\n{}",
        imp_ghost
    );

    // Dynamic `getattr(self, f'{key}_schema')` dispatch rule must ALSO exclude `union_schema`
    // from `dead` `test_only` even when `union_schema` has a direct test call (`gen.union_schema()`)!
    let dead_xml = ripgraph::run_dead_with_limit(
        tmp.path(),
        Some("flat/"),
        true,
        None,
        0,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        !dead_xml.contains("union_schema")
            && !dead_xml.contains("int_schema")
            && !dead_xml.contains("invalid_schema"),
        "Expected dynamic `getattr(self, f'{{key}}_schema')` dispatch to keep `union_schema` off `dead` unused AND test_only:\n{}",
        dead_xml
    );
}

#[test]
fn v0124_typescript_nestjs_field_review_all_findings() {
    let tmp = TempDir::new().unwrap();

    let write = |root: &std::path::Path, rel: &str, body: &str| {
        let p = root.join(rel);
        if let Some(par) = p.parent() {
            std::fs::create_dir_all(par).unwrap();
        }
        std::fs::write(p, body).unwrap();
    };
    // 1. Abstract classes + abstract method + concrete method + subclass + super()
    write(
        tmp.path(),
        "packages/core/base.ts",
        r#"export abstract class ClientProxy {
  abstract connect(): Promise<void>;
  send(pattern: string): string {
    return pattern;
  }
  private internalFlush(): void {}
}

export class TcpClient extends ClientProxy {
  async connect(): Promise<void> {}
  override send(pattern: string): string {
    return super.send(pattern);
  }
}
"#,
    );

    // 2. Interface + implementor + Promise bare callback param `resolve` + local object mock
    write(
        tmp.path(),
        "packages/core/resolver.ts",
        r#"export interface Resolver {
  resolve(app: string): void;
}

export class RoutesResolver implements Resolver {
  resolve(app: string): void {
    void app;
  }
}

export class Plain {
  ping(): number {
    return 1;
  }
}

export class CatsService {
  findAll(): string[] {
    return [];
  }
}
"#,
    );

    // 3. Getters, setters, arrow-function class properties, value callbacks, renamed barrel
    write(
        tmp.path(),
        "packages/common/shapes.ts",
        r#"export const arrowFn = (n: number): number => n + 1;

export function useLater(): void {}

export function drainBuffer(buf: string): string {
  return buf;
}

export class Holder {
  private _val = 0;
  get value(): number {
    return this._val;
  }
  set value(v: number) {
    this._val = v;
  }
  get middlewares(): string[] {
    return [];
  }
  handle = (n: number): number => n * 2;
  static buildHelpMessage = (name: string): string => `help:${name}`;
}

export function Injectable(): ClassDecorator {
  return (target) => target;
}
"#,
    );

    // Type alias sharing the exact name `Injectable` with the decorator function above
    write(
        tmp.path(),
        "packages/common/injectable.interface.ts",
        r#"export type Injectable = unknown;
"#,
    );

    // Barrel with renamed re-export + star re-exports
    write(
        tmp.path(),
        "packages/common/index.ts",
        r#"export * from './injectable.interface.js';
export * from './shapes.js';
export { arrowFn as aliasedArrow } from './shapes.js';
"#,
    );

    // 4. Generic bounds (`class InstanceLoader<TInjector extends Injector>`) + constructor query ranking
    write(
        tmp.path(),
        "packages/core/injector.ts",
        r#"export class UnknownDependenciesException extends Error {
  constructor(msg: string) {
    super(msg);
  }
}

export class Injector {
  resolveConstructorParams(wrapper: string): string[] {
    return [wrapper];
  }
  loadProvider(wrapper: string): string[] {
    return this.resolveConstructorParams(wrapper);
  }
}

export class InstanceLoader<TInjector extends Injector = Injector> {
  constructor(private readonly injector: TInjector) {}
  createInstances(wrapper: string): string[] {
    return this.injector.loadProvider(wrapper);
  }
}
"#,
    );

    write(
        tmp.path(),
        "packages/app/helper.ts",
        r#"export function appHelper(): number {
  return 42;
}
"#,
    );

    // 5. Ambient `export declare class` + external base override (`Transform._transform`) + value ref (`drainBuffer`)
    write(
        tmp.path(),
        "packages/microservices/external.ts",
        r#"import { Transform } from 'stream';
import { drainBuffer } from '../common/shapes.js';
import { appHelper } from '../app/helper.js';

export declare class KafkaClient {
  connect(): Promise<void>;
}

export class SseStream extends Transform {
  _transform(chunk: unknown, _enc: string, cb: () => void): void {
    void chunk;
    cb();
  }
  unusedStreamHelper(): void {}
}

export function createGrpcHandler() {
  void appHelper();
  return { value: drainBuffer };
}
"#,
    );

    // 6. Cycles:
    //  - `import type` back-edge (NOT a runtime cycle)
    //  - erased interface-only cycle (NOT a runtime cycle)
    //  - lazy `() => import(...)` (NOT a runtime cycle)
    //  - real runtime value cycle (IS a runtime cycle)
    write(
        tmp.path(),
        "packages/http/node-request.ts",
        r#"import { setTextContentType } from './set-text-content-type.util.js';
export class NodeResponse {}
export function handleReq(res: NodeResponse) {
  return setTextContentType(res);
}
"#,
    );
    write(
        tmp.path(),
        "packages/http/set-text-content-type.util.ts",
        r#"import type { NodeResponse } from './node-request.js';
export function setTextContentType(res: NodeResponse) {
  return res;
}
"#,
    );
    write(
        tmp.path(),
        "packages/meta/dynamic-module.interface.ts",
        r#"import { ModuleMetadata } from './module-metadata.interface.js';
export interface DynamicModule extends ModuleMetadata {
  module: string;
}
"#,
    );
    write(
        tmp.path(),
        "packages/meta/module-metadata.interface.ts",
        r#"import { DynamicModule } from './dynamic-module.interface.js';
export interface ModuleMetadata {
  imports?: DynamicModule[];
}
"#,
    );
    write(
        tmp.path(),
        "packages/log/logger.ts",
        r#"import { ConsoleLogger } from './console-logger.js';
export class Logger {
  make() {
    return new ConsoleLogger();
  }
}
"#,
    );
    write(
        tmp.path(),
        "packages/log/console-logger.ts",
        r#"import { Logger } from './logger.js';
export class ConsoleLogger {
  parent() {
    return new Logger();
  }
}
"#,
    );

    // 6b. Round 2 items:
    //  - Same-file static arrow method passed by value: `.map(HelpReplFn.buildHelpMessage)`
    //  - Computed method names: `[self.staticMethodKey]()` / `[asyncMethodKey]()`
    //  - Class imported only as constructor param type in an undecorated class (no runtime cycle!)
    //  - Interface method `CanActivate::canActivate` + `for (const guard of guards) { guard.canActivate(ctx); }`
    write(
        tmp.path(),
        "packages/core/help-repl-fn.ts",
        r#"export class HelpReplFn {
  action(items: string[]): string[] {
    return items.map(HelpReplFn.buildHelpMessage);
  }
  static buildHelpMessage = (name: string): string => `help:${name}`;
}

export function buildDynamicModule(staticMethodKey: string, asyncMethodKey: string) {
  const self = { staticMethodKey };
  class InternalModuleClass {
    static [self.staticMethodKey]() {
      return 1;
    }
    static [asyncMethodKey]() {
      return 2;
    }
  }
  return InternalModuleClass;
}
"#,
    );
    write(
        tmp.path(),
        "packages/microservices/client-kafka.ts",
        r#"import { KafkaReplyPartitionAssigner } from './kafka-reply-partition-assigner.js';
export class ClientKafka {
  createAssigner() {
    return new KafkaReplyPartitionAssigner(this);
  }
  getTopic(): string {
    return 't';
  }
}
"#,
    );
    write(
        tmp.path(),
        "packages/microservices/kafka-reply-partition-assigner.ts",
        r#"import { ClientKafka } from './client-kafka.js';
export class KafkaReplyPartitionAssigner {
  constructor(private readonly client: ClientKafka) {}
  assign(): string {
    return this.client.getTopic();
  }
}
"#,
    );
    write(
        tmp.path(),
        "packages/common/can-activate.interface.ts",
        r#"export interface CanActivate {
  canActivate(context: string): boolean;
}
"#,
    );
    write(
        tmp.path(),
        "packages/core/guards-consumer.ts",
        r#"import { CanActivate } from '../common/can-activate.interface.js';

export class RolesGuard implements CanActivate {
  canActivate(context: string): boolean {
    return context.length > 0;
  }
}

export class GuardsConsumer {
  tryActivate(guards: CanActivate[], context: string): boolean {
    for (const guard of guards) {
      if (!guard.canActivate(context)) {
        return false;
      }
    }
    return true;
  }
}
"#,
    );

    write(
        tmp.path(),
        "packages/core/nest-factory.ts",
        r#"export class NestFactoryStatic {
  public async create(module: unknown): Promise<string>;
  public async create(module: unknown, opts: Record<string, unknown>): Promise<string>;
  public async create(module: unknown, adapter: unknown, opts: Record<string, unknown>): Promise<string>;
  public async create(
    module: unknown,
    adapterOrOpts?: unknown,
    opts?: Record<string, unknown>,
  ): Promise<string> {
    void module;
    void adapterOrOpts;
    void opts;
    return 'app';
  }
}
"#,
    );
    write(
        tmp.path(),
        "packages/pkg/enums/http-status.enum.ts",
        r#"export interface ArgumentMetadata {
  type: string;
}

export enum HttpStatus {
  BAD_REQUEST = 400,
}
"#,
    );
    write(
        tmp.path(),
        "packages/pkg/enums/back.ts",
        r#"import { HttpStatus } from './index.js';
export function badStatus(): number {
  return HttpStatus.BAD_REQUEST;
}
"#,
    );
    write(
        tmp.path(),
        "packages/pkg/enums/index.ts",
        r#"export * from './http-status.enum.js';
export * from './back.js';
"#,
    );
    write(
        tmp.path(),
        "packages/pkg/pipes/float.pipe.ts",
        r#"import { ArgumentMetadata, HttpStatus } from '../index.js';
export class ParseFloatPipe {
  transform(v: string, meta: ArgumentMetadata): number {
    void meta;
    if (!v) throw new Error(String(HttpStatus.BAD_REQUEST));
    return Number(v);
  }
}
"#,
    );
    write(
        tmp.path(),
        "packages/core/context-creator.ts",
        r#"export abstract class ContextCreator {
  public abstract createConcreteContext<T>(metadata: T[]): T[];
  public getGlobalMetadata?<T>(): T[];
  public createContext<T>(): T[] {
    const g = this.getGlobalMetadata ? this.getGlobalMetadata<T>() : [];
    return this.createConcreteContext(g);
  }
}

export class GuardsContextCreator extends ContextCreator {
  public createConcreteContext<T>(metadata: T[]): T[] {
    return metadata;
  }
  public getGlobalMetadata<T>(): T[] {
    return [];
  }
}

export abstract class ModuleRef {
  public abstract resolve<T>(token: string): Promise<T>;
  public abstract resolve<T>(token: string, ctxId: string): Promise<T>;
  public abstract resolve<T>(token: string, ctxId: string, opts: { strict: boolean }): Promise<T>;
  public abstract resolve<T>(token: string, opts: { strict: boolean }): Promise<T>;
}
"#,
    );
    write(
        tmp.path(),
        "packages/core/fastify-adapter.ts",
        r#"export class FastifyAdapter {
  private readonly versionConstraint = {
    storage() {
      return {
        get(key: string) {
          return key;
        },
      };
    },
  };

  public get(path: string): string {
    return path;
  }
}

export function registerRoute(adapter: FastifyAdapter): string {
  return adapter.get('/health');
}
"#,
    );
    write(
        tmp.path(),
        "packages/pkg/pipes/type-only-barrel.ts",
        r#"import { HttpStatus } from '../index.js';
export class TypeOnlyBarrelUser {
  status(s: HttpStatus): HttpStatus {
    return s;
  }
}
"#,
    );
    write(
        tmp.path(),
        "packages/pkg/pipes/index.ts",
        r#"export * from './float.pipe.js';
export * from './type-only-barrel.js';
"#,
    );
    write(
        tmp.path(),
        "packages/pkg/index.ts",
        r#"export * from './enums/index.js';
export * from './pipes/index.js';
"#,
    );

    // 7. Consumer exercising abstract base, interface field, Promise resolve, local mock, getters,
    //    arrow properties, callback value ref, renamed barrel export, lazy import, and @Injectable
    write(
        tmp.path(),
        "packages/app/use.ts",
        r#"import { ClientProxy } from '../core/base.js';
import { Resolver, Plain, CatsService } from '../core/resolver.js';
import { arrowFn, aliasedArrow, Holder, useLater, Injectable } from '../common/index.js';
import { InstanceLoader } from '../core/injector.js';

@Injectable()
export class NestApp {
  constructor(
    private readonly routesResolver: Resolver,
    private readonly proxy: ClientProxy,
    private readonly loader: InstanceLoader,
    private readonly cats: CatsService,
  ) {}

  run(h: Holder): number {
    this.routesResolver.resolve('app');
    this.proxy.send('ping');
    this.loader.createInstances('w');
    this.cats.findAll();
    const { middlewares } = h;
    void middlewares;
    const v = h.value;
    h.value = v + 1;
    const n = h.handle(3);
    Holder.buildHelpMessage('ok');
    setTimeout(useLater, 10);
    const mock = { ping: () => 5 };
    mock.ping();
    const p = new Plain();
    p.ping();
    const a1 = arrowFn(1);
    const a2 = aliasedArrow(2);
    return a1 + a2 + n;
  }

  async waitReady(): Promise<number> {
    return new Promise((resolve) => {
      resolve(1);
    });
  }

  async loadLazy() {
    return () => import('../microservices/external.js');
  }
}

export class CrossFileClient extends ClientProxy {
  async connect(): Promise<void> {}
  override send(pattern: string): string {
    return super.send(pattern);
  }
}

export function callAbstractParam(b: ClientProxy): string {
  return b.send('param');
}
"#,
    );

    // 8. Test file with describe('ClientProxy') / describe('send') and object-literal mock for CatsService
    write(
        tmp.path(),
        "packages/app/app.spec.ts",
        r#"import { ClientProxy } from '../core/base.js';
import { CatsService } from '../core/resolver.js';
import { drainBuffer } from '../common/shapes.js';

describe('ClientProxy', () => {
  describe('send', () => {
    it('should call publish', () => {
      const c = {} as ClientProxy;
      c.send('t');
      drainBuffer('x');
    });
  });
});

describe('Cats', () => {
  let catsService = { findAll: () => ['test'] };
  it('uses mock', () => {
    catsService.findAll();
    void CatsService;
  });
});
"#,
    );

    ripgraph::index_repo(tmp.path(), 50, false).unwrap();

    // --- Finding #1 & #11e: Abstract class + super.send() + describe: test block prefix ---
    let imp_send = ripgraph::run_impact(
        tmp.path(),
        "ClientProxy.send",
        None,
        2,
        10,
        3000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_send.contains("symbol=\"ClientProxy::send\"")
            && imp_send.contains("packages/core/base.ts")
            && imp_send.contains("packages/app/use.ts")
            && imp_send.contains("TcpClient::send")
            && imp_send.contains("CrossFileClient::send")
            && imp_send.contains("callAbstractParam")
            && imp_send.contains("describe:ClientProxy::describe:send::it(\"should call publish\")"),
        "Expected ClientProxy.send to target abstract class method (not describe block) and find use.ts + cross-file super.send() + typed param:\n{}",
        imp_send
    );

    // --- Finding #2: Promise `resolve(1)` NOT linked to RoutesResolver::resolve; `this.routesResolver.resolve` IS linked ---
    let imp_resolve = ripgraph::run_impact(
        tmp.path(),
        "RoutesResolver.resolve",
        None,
        2,
        10,
        3000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_resolve.contains("NestApp::run")
            && !imp_resolve.contains("waitReady")
            && imp_resolve.contains("prod_hop1=\"1\""),
        "Expected RoutesResolver.resolve to link ONLY this.routesResolver.resolve (not Promise resolve param):\n{}",
        imp_resolve
    );

    // --- Finding #3: Local object mocks must NOT link to Plain::ping or CatsService::findAll ---
    let imp_ping = ripgraph::run_impact(
        tmp.path(),
        "Plain.ping",
        None,
        2,
        10,
        3000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    let imp_ping_all = imp_ping
        .split("</all_caller_files>")
        .next()
        .unwrap_or(&imp_ping);
    assert!(
        imp_ping.contains("prod_hop1=\"1\"")
            && imp_ping_all.contains("L30")
            && !imp_ping_all.contains("L28"),
        "Expected Plain.ping to link ONLY p.ping() on L30 (not local mock.ping() on L28):\n{}",
        imp_ping
    );
    let imp_cats = ripgraph::run_impact(
        tmp.path(),
        "CatsService.findAll",
        None,
        2,
        10,
        3000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_cats.contains("prod_hop1=\"1\"") && imp_cats.contains("test_hop1=\"0\""),
        "Expected CatsService.findAll NOT to link mock catsService.findAll() in app.spec.ts:\n{}",
        imp_cats
    );

    // --- Finding #4: Getters (`value`, `middlewares`) count as uses & are NOT unused in dead ---
    let imp_mw = ripgraph::run_impact(
        tmp.path(),
        "Holder.middlewares",
        None,
        2,
        10,
        3000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_mw.contains("packages/app/use.ts") && imp_mw.contains("prod_hop1=\"1\""),
        "Expected destructured getter read `const {{ middlewares }} = h` to link to Holder::middlewares:\n{}",
        imp_mw
    );
    let imp_val = ripgraph::run_impact(
        tmp.path(),
        "Holder.value",
        None,
        2,
        10,
        3000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_val.contains("packages/app/use.ts") && imp_val.contains("prod_hop1=\"1\""),
        "Expected getter read `h.value` to link to Holder::value:\n{}",
        imp_val
    );

    // --- Finding #5: Arrow functions stored as class properties are indexed & linked ---
    let find_help = ripgraph::run_find(
        tmp.path(),
        &ripgraph::graph::FindFilter {
            kind: None,
            path_prefix: None,
            name_contains: Some("buildHelpMessage"),
            min_callers: None,
            max_callers: None,
            exported_only: false,
            unused_only: false,
            include_tests: false,
            limit: 10,
        },
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        find_help.contains("Holder::buildHelpMessage") && find_help.contains("prod_callers=\"1\""),
        "Expected static arrow property Holder::buildHelpMessage to be indexed with 1 prod caller:\n{}",
        find_help
    );
    let imp_handle = ripgraph::run_impact(
        tmp.path(),
        "Holder.handle",
        None,
        2,
        10,
        3000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_handle.contains("packages/app/use.ts") && imp_handle.contains("prod_hop1=\"1\""),
        "Expected instance arrow property Holder::handle to be indexed and linked:\n{}",
        imp_handle
    );

    // --- Finding #6: `dead` excludes `export declare class`, external base `_transform`, and value refs (`drainBuffer`, `useLater`) ---
    let dead_xml = ripgraph::run_dead_with_limit(
        tmp.path(),
        None,
        true,
        None,
        0,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        !dead_xml.contains("KafkaClient")
            && !dead_xml.contains("_transform")
            && !dead_xml.contains("drainBuffer")
            && !dead_xml.contains("useLater")
            && !dead_xml.contains("Holder::middlewares")
            && dead_xml.contains("unusedStreamHelper"),
        "Expected dead to exclude declare class, Transform::_transform, drainBuffer/useLater value refs, and read getters, while catching unusedStreamHelper:\n{}",
        dead_xml
    );
    let imp_later = ripgraph::run_impact(
        tmp.path(),
        "useLater",
        None,
        2,
        10,
        3000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_later.contains("packages/app/use.ts") && imp_later.contains("prod_hop1=\"1\""),
        "Expected `setTimeout(useLater, 10)` to show up as caller of useLater:\n{}",
        imp_later
    );

    // --- Finding #7: `cycles` ignores `import type`, erased interfaces, and lazy `import()`,
    //     keeps real runtime cycles (direct `console-logger <-> logger` AND barrel cycles!) ---
    let file_cyc = ripgraph::run_cycles(tmp.path(), "file", OutputFormat::Xml, false).unwrap();
    assert!(
        file_cyc.contains("console-logger.ts")
            && file_cyc.contains("logger.ts")
            && file_cyc.contains("packages/pkg/enums/back.ts")
            && file_cyc.contains("packages/pkg/enums/index.ts")
            && file_cyc.contains("packages/pkg/pipes/float.pipe.ts")
            && file_cyc.contains("packages/pkg/index.ts")
            && file_cyc.contains("packages/pkg/pipes/index.ts")
            && !file_cyc.contains("type-only-barrel.ts")
            && !file_cyc.contains("node-request.ts")
            && !file_cyc.contains("dynamic-module.interface.ts"),
        "Expected runtime file cycles to contain console-logger <-> logger AND both barrel cycles (not type-only imports):\n{}",
        file_cyc
    );
    let file_cyc_with_types = ripgraph::run_cycles_with_options(
        tmp.path(),
        "file",
        true,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        file_cyc_with_types.contains("node-request.ts")
            && file_cyc_with_types.contains("dynamic-module.interface.ts"),
        "Expected `--include-type-only` to surface import-type and interface-only cycles:\n{}",
        file_cyc_with_types
    );
    let mod_cyc = ripgraph::run_cycles(tmp.path(), "module", OutputFormat::Xml, false).unwrap();
    assert!(
        mod_cyc.contains("count=\"0\""),
        "Expected 0 runtime module cycles (lazy import() must not create a module cycle):\n{}",
        mod_cyc
    );

    // --- Finding #8: `impact Injectable` picks value function over type alias & shows type alias in <other_matches> ---
    let imp_inj = ripgraph::run_impact(
        tmp.path(),
        "Injectable",
        None,
        2,
        10,
        3000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_inj.contains("path=\"packages/common/shapes.ts\"")
            && imp_inj.contains("<other_matches>")
            && imp_inj.contains("injectable.interface.ts")
            && imp_inj.contains("(type,"),
        "Expected `impact Injectable` to choose function over type alias and show type in <other_matches>:\n{}",
        imp_inj
    );

    // --- Finding #9 & #10: Renamed barrel export `aliasedArrow(2)` links to `arrowFn`, and import/re-export lines are NOT callers ---
    let imp_arrow_json = ripgraph::run_impact(
        tmp.path(),
        "arrowFn",
        None,
        2,
        10,
        3000,
        ClassifierBackend::None,
        OutputFormat::Json,
        false,
    )
    .unwrap();
    let v: serde_json::Value = serde_json::from_str(&imp_arrow_json).unwrap();
    let hop1 = v["report"]["hop1_callers"].as_array().unwrap();
    assert!(
        hop1.iter().all(|c| c["edge_kind"] != "imports"),
        "Expected NO import/re-export lines in hop1_callers for function arrowFn:\n{}",
        imp_arrow_json
    );
    assert_eq!(
        v["report"]["prod_hop1_count"].as_u64(),
        Some(2),
        "Expected exact 2 prod call sites (arrowFn on L31 + aliasedArrow on L32, NO import lines):\n{}",
        imp_arrow_json
    );
    assert!(
        hop1.iter().any(|c| c["file_path"] == "packages/app/use.ts" && c["line"] == 31)
            && hop1.iter().any(|c| c["file_path"] == "packages/app/use.ts" && c["line"] == 32),
        "Expected both arrowFn(1) on L31 and aliasedArrow(2) on L32 of use.ts to resolve to arrowFn:\n{}",
        imp_arrow_json
    );

    // --- Finding #11a: Generic bound `<TInjector extends Injector>` enables `path` through `InstanceLoader` -> `Injector::resolveConstructorParams` ---
    let path_out = ripgraph::run_path(
        tmp.path(),
        "InstanceLoader.createInstances",
        "Injector.resolveConstructorParams",
        5,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        path_out.contains("Injector::loadProvider")
            && path_out.contains("Injector::resolveConstructorParams")
            && !path_out.contains("count=\"0\""),
        "Expected generic bound `<TInjector extends Injector>` to enable call path:\n{}",
        path_out
    );

    // --- Finding #11b: Query "resolve constructor dependencies injector" ranks Injector::resolveConstructorParams above UnknownDependenciesException::constructor ---
    let q_out = ripgraph::run_query(
        tmp.path(),
        "resolve constructor dependencies injector",
        2500,
        8,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    let pos_resolve = q_out
        .find("resolveConstructorParams")
        .expect("Query must surface Injector::resolveConstructorParams");
    if let Some(pos_ctor) = q_out.find("UnknownDependenciesException::constructor") {
        assert!(
            pos_resolve < pos_ctor,
            "Expected Injector::resolveConstructorParams to rank above UnknownDependenciesException::constructor:\n{}",
            q_out
        );
    }

    // --- Finding #11c & #11d: `find --limit 0` returns ALL matching symbols, and `private` methods have exported="false" ---
    let find_all = ripgraph::run_find(
        tmp.path(),
        &ripgraph::graph::FindFilter {
            kind: Some(ripgraph::model::SymbolKind::Method),
            path_prefix: Some("packages/core/base.ts"),
            name_contains: None,
            min_callers: None,
            max_callers: None,
            exported_only: false,
            unused_only: false,
            include_tests: false,
            limit: 0,
        },
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        find_all.contains("count=\"5\"")
            && find_all.contains("name=\"ClientProxy::internalFlush\" kind=\"method\" exported=\"false\"")
            && find_all.contains("name=\"ClientProxy::send\" kind=\"method\" exported=\"true\""),
        "Expected `find --limit 0` to return all 5 methods and mark private method exported=\"false\":\n{}",
        find_all
    );

    // Also verify `export declare class KafkaClient` has exported="true"
    let find_kafka = ripgraph::run_find(
        tmp.path(),
        &ripgraph::graph::FindFilter {
            kind: Some(ripgraph::model::SymbolKind::Class),
            path_prefix: Some("packages/microservices/external.ts"),
            name_contains: Some("KafkaClient"),
            min_callers: None,
            max_callers: None,
            exported_only: false,
            unused_only: false,
            include_tests: false,
            limit: 0,
        },
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        find_kafka.contains("name=\"KafkaClient\" kind=\"class\" exported=\"true\""),
        "Expected `export declare class KafkaClient` to have exported=\"true\":\n{}",
        find_kafka
    );

    // --- Round 2 item #1: Same-file static method passed by value `.map(HelpReplFn.buildHelpMessage)` ---
    let imp_static_val = ripgraph::run_impact(
        tmp.path(),
        "HelpReplFn.buildHelpMessage",
        None,
        2,
        10,
        3000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_static_val.contains("packages/core/help-repl-fn.ts")
            && imp_static_val.contains("HelpReplFn::action")
            && imp_static_val.contains("prod_hop1=\"1\""),
        "Expected `.map(HelpReplFn.buildHelpMessage)` to link to HelpReplFn::buildHelpMessage:\n{}",
        imp_static_val
    );

    // --- Round 2 item #2: Computed method names & interface method signatures excluded from `dead` ---
    assert!(
        !dead_xml.contains("[self.staticMethodKey]")
            && !dead_xml.contains("[asyncMethodKey]")
            && !dead_xml.contains("HelpReplFn::buildHelpMessage")
            && !dead_xml.contains("CanActivate::canActivate"),
        "Expected dead to skip computed method names, static value-ref methods, and interface method signatures:\n{}",
        dead_xml
    );

    // --- Round 2 item #3: Undecorated class importing ClientKafka only as param type must NOT form runtime cycle ---
    assert!(
        !file_cyc.contains("client-kafka.ts")
            && !file_cyc.contains("kafka-reply-partition-assigner.ts"),
        "Expected undecorated type-only class import (client-kafka <-> kafka-reply-partition-assigner) NOT to form a runtime cycle:\n{}",
        file_cyc
    );
    assert!(
        file_cyc_with_types.contains("client-kafka.ts")
            && file_cyc_with_types.contains("kafka-reply-partition-assigner.ts"),
        "Expected `--include-type-only` to surface the elided class-type cycle:\n{}",
        file_cyc_with_types
    );

    // --- Round 2 item #4: Interface method `CanActivate.canActivate` is indexed & linked via `for (const guard of guards)` ---
    let imp_can_act = ripgraph::run_impact(
        tmp.path(),
        "CanActivate.canActivate",
        None,
        2,
        10,
        3000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_can_act.contains("symbol=\"CanActivate::canActivate\"")
            && imp_can_act.contains("packages/core/guards-consumer.ts")
            && imp_can_act.contains("GuardsConsumer::tryActivate")
            && imp_can_act.contains("prod_hop1=\"1\""),
        "Expected CanActivate.canActivate to be indexed and linked from `for (const guard of guards)`:\n{}",
        imp_can_act
    );
    let imp_roles_guard = ripgraph::run_impact(
        tmp.path(),
        "RolesGuard.canActivate",
        None,
        2,
        10,
        3000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_roles_guard.contains("GuardsConsumer::tryActivate")
            && imp_roles_guard.contains("prod_hop1=\"1\""),
        "Expected RolesGuard.canActivate to also receive polymorphic caller from GuardsConsumer::tryActivate:\n{}",
        imp_roles_guard
    );

    // --- Round 3 regression check: class method overloads must NOT split into separate symbols ---
    let find_create = ripgraph::run_find(
        tmp.path(),
        &ripgraph::graph::FindFilter {
            kind: Some(ripgraph::model::SymbolKind::Method),
            path_prefix: Some("packages/core/nest-factory.ts"),
            name_contains: Some("create"),
            min_callers: None,
            max_callers: None,
            exported_only: false,
            unused_only: false,
            include_tests: false,
            limit: 0,
        },
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        find_create.contains("count=\"1\"") && find_create.contains("NestFactoryStatic::create"),
        "Expected overloaded NestFactoryStatic::create to be indexed ONCE (not 4 times):\n{}",
        find_create
    );

    // --- Round 4 checks: optional base method reaches overrides, abstract overloads fold,
    //     nested object literal method keeps its own path without stealing class callers ---
    let imp_global_meta = ripgraph::run_impact(
        tmp.path(),
        "GuardsContextCreator.getGlobalMetadata",
        None,
        2,
        10,
        3000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_global_meta.contains("ContextCreator::createContext")
            && imp_global_meta.contains("prod_hop1=\"1\""),
        "Expected optional base method `this.getGlobalMetadata<T>()` to reach GuardsContextCreator::getGlobalMetadata:\n{}",
        imp_global_meta
    );

    let find_abs_resolve = ripgraph::run_find(
        tmp.path(),
        &ripgraph::graph::FindFilter {
            kind: Some(ripgraph::model::SymbolKind::Method),
            path_prefix: Some("packages/core/context-creator.ts"),
            name_contains: Some("resolve"),
            min_callers: None,
            max_callers: None,
            exported_only: false,
            unused_only: false,
            include_tests: false,
            limit: 0,
        },
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        find_abs_resolve.contains("count=\"1\"") && find_abs_resolve.contains("ModuleRef::resolve"),
        "Expected 4 all-abstract overloads of ModuleRef::resolve to fold into 1 symbol:\n{}",
        find_abs_resolve
    );

    let find_fastify_get = ripgraph::run_find(
        tmp.path(),
        &ripgraph::graph::FindFilter {
            kind: Some(ripgraph::model::SymbolKind::Method),
            path_prefix: Some("packages/core/fastify-adapter.ts"),
            name_contains: Some("get"),
            min_callers: None,
            max_callers: None,
            exported_only: false,
            unused_only: false,
            include_tests: false,
            limit: 0,
        },
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        find_fastify_get.contains("name=\"FastifyAdapter::versionConstraint::storage::get\" kind=\"method\" exported=\"true\" prod_callers=\"0\"")
            && find_fastify_get.contains("name=\"FastifyAdapter::get\" kind=\"method\" exported=\"true\" prod_callers=\"1\""),
        "Expected nested object-literal get() to carry its full path and NOT steal FastifyAdapter::get callers:\n{}",
        find_fastify_get
    );
}

#[test]
fn v0124_tsx_excalidraw_field_review_all_findings() {
    let tmp = TempDir::new().unwrap();

    write_test_file(
        &tmp,
        "src/components.tsx",
        r#"import React, { forwardRef, memo, useCallback, useState } from "react";

export function FnComp({ label }: { label: string }) {
  return <span>{label}</span>;
}

export const ArrowComp = ({ label }: { label: string }) => <b>{label}</b>;

export const MemoComp = memo(({ n }: { n: number }) => <i>{n}</i>);

export const RefComp = forwardRef<HTMLDivElement, { t: string }>((props, ref) => (
  <div ref={ref}>{props.t}</div>
));

const MenuItem = ({ text }: { text: string }) => <li>{text}</li>;
const Menu = ({ children }: { children: React.ReactNode }) => <ul>{children}</ul>;
Menu.Item = MenuItem;
export default Menu;

const DropdownTrigger = () => <button>open</button>;
const DropdownBase = ({ children }: { children: React.ReactNode }) => <div>{children}</div>;
export const Dropdown = Object.assign(DropdownBase, { Trigger: DropdownTrigger });

export function useCounter(start: number) {
  const [n, setN] = useState(start);
  const inc = useCallback(() => setN((x) => x + 1), []);
  return { n, inc };
}
"#,
    );

    write_test_file(
        &tmp,
        "src/App.tsx",
        r#"import React from "react";
import { ExternalBox } from "@acme/ui";
import Menu, { ArrowComp, Dropdown, FnComp, MemoComp, RefComp, useCounter } from "./components";

const Local = ({ x }: { x: number }) => <p>{x}</p>;

function handleSave() {
  return 1;
}

export function App() {
  const { n, inc } = useCounter(0);
  const onReset = () => handleSave();
  return (
    <div>
      <FnComp label="a" />
      <ArrowComp label="b"></ArrowComp>
      <MemoComp n={n} />
      <RefComp t="r" />
      <Local x={1} />
      <Menu>
        <Menu.Item text="i" />
      </Menu>
      <Dropdown>
        <Dropdown.Trigger />
      </Dropdown>
      <ExternalBox />
      <button onClick={handleSave}>save</button>
      <button onClick={() => handleSave()}>save2</button>
      <button onClick={inc}>inc</button>
      <button onClick={onReset}>reset</button>
    </div>
  );
}

export class Board extends React.Component<{}, { z: number }> {
  state = { z: 0 };
  private onPointerDown = () => {
    this.setState({ z: 1 });
  };
  handleCanvasContextMenu = () => {
    return 1;
  };
  handleWheel() {
    return 2;
  }
  render() {
    return (
      <canvas
        onPointerDown={this.onPointerDown}
        onContextMenu={this.handleCanvasContextMenu}
        onWheel={this.handleWheel.bind(this)}
      >
        <FnComp label="c" />
      </canvas>
    );
  }
}
"#,
    );

    write_test_file(
        &tmp,
        "src/more.tsx",
        r#"import React from "react";
import { FnComp } from "./components";

export const Cond = ({ show }: { show: boolean }) => (
  <div>
    {show && <FnComp label="x" />}
    {show ? <FnComp label="y" /> : null}
  </div>
);

export const RenderProp = ({ render }: { render: (n: number) => React.ReactNode }) => <>{render(1)}</>;

export const UseRender = () => <RenderProp render={(n) => <FnComp label={String(n)} />} />;

export function ExternalBox() {
  return <div />;
}
"#,
    );

    // Finding #3: module-level `||` fallback value reference
    write_test_file(
        &tmp,
        "src/hooks/useSyncExternalStore.ts",
        r#"import React from "react";

function useSyncExternalStorePolyfill<T>(subscribe: () => void, getSnapshot: () => T): T {
  subscribe();
  return getSnapshot();
}

export const useSyncExternalStore =
  React.useSyncExternalStore || useSyncExternalStorePolyfill;
"#,
    );
    write_test_file(
        &tmp,
        "src/hooks/useSyncExternalStore.test.ts",
        r#"import { useSyncExternalStore } from "./useSyncExternalStore";
describe("useSyncExternalStore", () => {
  it("works", () => {
    useSyncExternalStore(() => {}, () => 1);
  });
});
"#,
    );

    // Finding #4: unresolved production call & getter read held back from `dead` test_only
    write_test_file(
        &tmp,
        "src/fonts/ExcalidrawFontFace.ts",
        r#"export class ExcalidrawFontFace {
  private _ff = {};
  public get fontFace() {
    return this._ff;
  }
  public toCSS(): string {
    return "@font-face {}";
  }
  public onlyInTest(): number {
    return 42;
  }
}
"#,
    );
    write_test_file(
        &tmp,
        "src/fonts/Fonts.ts",
        r#"import { ExcalidrawFontFace } from "./ExcalidrawFontFace";

export function renderFonts(map: Map<string, any>) {
  const css: string[] = [];
  for (const [, fontFace] of map.entries()) {
    const native = fontFace.fontFace;
    css.push(fontFace.toCSS());
    if (!native) break;
  }
  return css;
}
"#,
    );
    write_test_file(
        &tmp,
        "src/fonts/Fonts.test.ts",
        r#"import { ExcalidrawFontFace } from "./ExcalidrawFontFace";
describe("ExcalidrawFontFace", () => {
  it("formats css and exposes fontFace", () => {
    const f = new ExcalidrawFontFace();
    const _a = f.fontFace;
    f.toCSS();
    f.onlyInTest();
  });
});
"#,
    );

    // Finding #5: `impact file:line` on an overload signature
    write_test_file(
        &tmp,
        "packages/math/src/point.ts",
        r#"export type GlobalPoint = [number, number];
export function pointFrom(x: number, y: number): GlobalPoint;
export function pointFrom(x: number, y: number, z: number): GlobalPoint;
export function pointFrom(x: number, y: number): GlobalPoint {
  return [x, y];
}
"#,
    );
    write_test_file(
        &tmp,
        "packages/math/src/use.ts",
        r#"import { pointFrom } from "./point";
export function makeOrigin() {
  return pointFrom(0, 0);
}
"#,
    );

    // Finding #6: `type _ = Assert<...>`, config hooks, plugin object hooks, and generated Emscripten file
    write_test_file(
        &tmp,
        "src/Scene.ts",
        r#"type Assert<T extends true> = T;
type _ = Assert<true>;
export function sceneOk(): number {
  return 1;
}
"#,
    );
    write_test_file(
        &tmp,
        "vite.config.mts",
        r#"export const build = {
  rollupOptions: {
    output: {
      manualChunks: (id: string) => id,
    },
  },
};
export function lazyChunksPlugin() {
  return {
    generateBundle() {
      return null;
    },
  };
}
"#,
    );
    write_test_file(
        &tmp,
        "scripts/plugins.ts",
        r#"export function bundleStatsPlugin() {
  return {
    writeBundle() {
      return null;
    },
  };
}
"#,
    );
    write_test_file(
        &tmp,
        "src/vendor/woff2-bindings.ts",
        r#"// Emscripten-generated WebAssembly bindings — DO NOT EDIT
let HEAPU8: Uint8Array;
let HEAP32: Int32Array;
export function emscriptenInternalHelper() {
  return HEAPU8.length + HEAP32.length;
}
"#,
    );

    // Regression guards for `dead` unresolved-call hold-back:
    // Unrelated receivers (`this.producer.send`, `natsClient?.close`, `auth_flow.close`,
    // `class _CookieCompatRequest(urllib.request.Request)`) must NOT hide test-only methods!
    write_test_file(
        &tmp,
        "src/client/client-proxy.ts",
        r#"export abstract class ClientProxy {
  public send(pattern: string) {
    return pattern;
  }
  public close() {
    return;
  }
}
"#,
    );
    write_test_file(
        &tmp,
        "src/client/client-kafka.ts",
        r#"import { ClientProxy } from "./client-proxy";
export class ClientKafka extends ClientProxy {
  private producer: any;
  public dispatch(natsClient: any, msg: string) {
    this.producer.send(msg);
    natsClient?.close();
  }
}
"#,
    );
    write_test_file(
        &tmp,
        "src/client/client-proxy.spec.ts",
        r#"import { ClientProxy } from "./client-proxy";
describe("ClientProxy", () => {
  it("calls send and close", () => {
    const p = {} as ClientProxy;
    p.send("a");
    p.close();
  });
});
"#,
    );
    write_test_file(
        &tmp,
        "pypkg/_client.py",
        r#"import urllib.request

class HTTPError(Exception):
    @property
    def request(self):
        return None

class _CookieCompatRequest(urllib.request.Request):
    """Compat wrapper."""
    pass

class Client:
    def close(self):
        pass

    def run_auth(self, auth_flow):
        auth_flow.close()
"#,
    );
    write_test_file(
        &tmp,
        "pypkg/tests/test_client.py",
        r#"from pypkg._client import Client, HTTPError

def test_close_and_error():
    c = Client()
    c.close()
    e = HTTPError()
    assert e.request is None
"#,
    );

    ripgraph::index_repo(tmp.path(), 0, true).unwrap();

    // 1. JSX tags link to function, arrow, memo, forwardRef, local, default-export, and compound member components
    let imp_fn = ripgraph::run_impact(
        tmp.path(),
        "FnComp",
        None,
        2,
        10,
        3000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_fn.contains("prod_hop1=\"5\"")
            && imp_fn.contains("App (L11-34): L16")
            && imp_fn.contains("Board::render (L47-57): L54")
            && imp_fn.contains("Cond (L4-9): L6, L7")
            && imp_fn.contains("UseRender (L13-13): L13"),
        "Expected FnComp to link all 5 JSX usages (App, Board.render, &&, ternary, render-prop):\n{}",
        imp_fn
    );

    for (sym, expected_file, expected_line) in [
        ("ArrowComp", "src/App.tsx", "L17"),
        ("MemoComp", "src/App.tsx", "L18"),
        ("RefComp", "src/App.tsx", "L19"),
        ("Local", "src/App.tsx", "L20"),
        ("Menu", "src/App.tsx", "L21"),
        ("MenuItem", "src/App.tsx", "L22"),
        ("DropdownTrigger", "src/App.tsx", "L25"),
    ] {
        let imp = ripgraph::run_impact(
            tmp.path(),
            sym,
            None,
            2,
            10,
            3000,
            ClassifierBackend::None,
            OutputFormat::Xml,
            false,
        )
        .unwrap();
        assert!(
            imp.contains(expected_file) && imp.contains(expected_line),
            "Expected JSX component `{}` to link from `{}` `{}`:\n{}",
            sym,
            expected_file,
            expected_line,
            imp
        );
    }

    // External `@acme/ui` `<ExternalBox />` must NOT falsely link to unrelated local `more.tsx:ExternalBox`
    let imp_ext_box = ripgraph::run_impact(
        tmp.path(),
        "ExternalBox",
        None,
        2,
        10,
        3000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_ext_box.contains("prod_hop1=\"0\"") && !imp_ext_box.contains("<hop1_callers"),
        "External package `<ExternalBox />` must NOT link to unrelated local ExternalBox:\n{}",
        imp_ext_box
    );

    // 2. JSX attribute handler references (bare, `this.prop`, `.bind(this)`)
    let imp_save = ripgraph::run_impact(
        tmp.path(),
        "handleSave",
        None,
        2,
        10,
        3000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_save.contains("L13") && imp_save.contains("L28") && imp_save.contains("L29"),
        "Expected handleSave to link from onReset (:13), JSX onClick={{handleSave}} (:28), and arrow (:29):\n{}",
        imp_save
    );

    for (sym, expected_line) in [
        ("Board.onPointerDown", "L50"),
        ("Board.handleCanvasContextMenu", "L51"),
        ("Board.handleWheel", "L52"),
    ] {
        let imp = ripgraph::run_impact(
            tmp.path(),
            sym,
            None,
            2,
            10,
            3000,
            ClassifierBackend::None,
            OutputFormat::Xml,
            false,
        )
        .unwrap();
        assert!(
            imp.contains("src/App.tsx") && imp.contains(expected_line),
            "Expected JSX prop handler `{}` to link from `src/App.tsx` `{}`:\n{}",
            sym,
            expected_line,
            imp
        );
    }

    // 3. Module-level `||` fallback counts for `useSyncExternalStorePolyfill`
    let imp_poly = ripgraph::run_impact(
        tmp.path(),
        "useSyncExternalStorePolyfill",
        None,
        2,
        10,
        3000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_poly.contains("L9") && imp_poly.contains("prod_hop1=\"1\""),
        "Expected module-level `||` fallback to link useSyncExternalStorePolyfill:\n{}",
        imp_poly
    );

    // 4 & 6. `dead --include-exported` holds back on unresolved prod calls/getters & filters noise
    let dead_exp = ripgraph::run_dead_with_limit(
        tmp.path(),
        None,
        true,
        None,
        0,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        !dead_exp.contains("useSyncExternalStorePolyfill"),
        "useSyncExternalStorePolyfill used in `||` must NOT be in dead:\n{}",
        dead_exp
    );
    assert!(
        !dead_exp.contains("ExcalidrawFontFace::toCSS")
            && !dead_exp.contains("ExcalidrawFontFace::fontFace"),
        "Symbols with unresolved prod calls/getter reads (toCSS, fontFace) must NOT be in dead test_only:\n{}",
        dead_exp
    );
    assert!(
        dead_exp.contains("ExcalidrawFontFace::onlyInTest"),
        "Genuinely test-only ExcalidrawFontFace::onlyInTest must STILL be reported in dead:\n{}",
        dead_exp
    );
    assert!(
        dead_exp.contains("ClientProxy::send")
            && dead_exp.contains("ClientProxy::close")
            && dead_exp.contains("Client::close")
            && dead_exp.contains("HTTPError::request"),
        "Unrelated-receiver calls (producer.send, natsClient.close, auth_flow.close, urllib.request.Request) must NOT hide test-only methods:\n{}",
        dead_exp
    );
    assert!(
        !dead_exp.contains("| _ (")
            && !dead_exp.contains("manualChunks")
            && !dead_exp.contains("generateBundle")
            && !dead_exp.contains("writeBundle")
            && !dead_exp.contains("emscriptenInternalHelper"),
        "`type _`, config/plugin object-literal hooks, and generated Emscripten code must be excluded from dead:\n{}",
        dead_exp
    );

    // 5. `impact file:line` on an overload signature resolves to the folded function
    let imp_overload = ripgraph::run_impact(
        tmp.path(),
        "packages/math/src/point.ts:2",
        None,
        2,
        10,
        3000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_overload.contains("symbol=\"pointFrom\"")
            && imp_overload.contains("lines=\"2-6\"")
            && imp_overload.contains("makeOrigin"),
        "Expected `impact packages/math/src/point.ts:2` on overload signature to resolve to pointFrom:\n{}",
        imp_overload
    );
}

#[test]
fn v0125_monorepo_tsconfig_extends_jsonc_workspaces_and_python_local_imports() {
    let tmp = TempDir::new().unwrap();

    // 1. Nested tsconfig.json + extends + JSONC trailing commas + per-app `@/*` isolation
    write_test_file(
        &tmp,
        "tsconfig.base.json",
        r#"{
  // Shared base config with trailing comma
  "compilerOptions": {
    "target": "ES2022",
    "paths": {
      "@shared/*": ["./packages/shared/src/*"],
    },
  },
}"#,
    );
    write_test_file(
        &tmp,
        "packages/tsconfig/package.json",
        r#"{ "name": "@org/tsconfig" }"#,
    );
    write_test_file(
        &tmp,
        "packages/tsconfig/nextjs.json",
        r#"{ "compilerOptions": { "jsx": "preserve" } }"#,
    );
    // Dify-style `web/tsconfig.json`: extends workspace package, `@/*` -> `./*` with NO `baseUrl`
    write_test_file(
        &tmp,
        "web/tsconfig.json",
        r#"{
  "extends": "@org/tsconfig/nextjs.json",
  "compilerOptions": {
    "paths": {
      "@/*": ["./*"],
      "~@/*": ["./*"],
    },
  },
}"#,
    );
    // Legacy nested app `_migration/legacy-web-app/tsconfig.json`: extends root base + own `@/*` -> `./src/*`
    write_test_file(
        &tmp,
        "_migration/legacy-web-app/tsconfig.json",
        r#"{
  "extends": "../../tsconfig.base.json",
  "compilerOptions": {
    /* JSONC comment + trailing comma */
    "baseUrl": ".",
    "paths": {
      "@/*": ["./src/*"],
    },
  },
}"#,
    );

    // Two distinct copies of `useCompany` (one in `web/`, one in `_migration/legacy-web-app/`)
    write_test_file(
        &tmp,
        "web/hooks/useCompany.ts",
        "export function useCompany() { return 'live'; }\n",
    );
    write_test_file(
        &tmp,
        "web/pages/Dashboard.tsx",
        r#"import { useCompany } from '@/hooks/useCompany';
export function Dashboard() {
  return useCompany();
}
"#,
    );
    write_test_file(
        &tmp,
        "_migration/legacy-web-app/src/hooks/useCompany.ts",
        "export function useCompany() { return 'migration'; }\n",
    );
    write_test_file(
        &tmp,
        "_migration/legacy-web-app/src/pages/LegacyPage.tsx",
        r#"import { useCompany } from '@/hooks/useCompany';
import { formatShared } from '@shared/fmt';
export function LegacyPage() {
  return formatShared(useCompany());
}
"#,
    );
    write_test_file(
        &tmp,
        "packages/shared/src/fmt.ts",
        "export function formatShared(s: string) { return s.trim(); }\n",
    );

    // Duplicate workspace packages (`packages/sdk` vs `_migration/packages/sdk`) sharing `@acme/sdk`
    write_test_file(
        &tmp,
        "packages/sdk/package.json",
        r#"{ "name": "@acme/sdk", "exports": { ".": { "source": "./src/index.ts", "import": "./dist/index.js" } } }"#,
    );
    write_test_file(
        &tmp,
        "packages/sdk/src/index.ts",
        "export function useProjectMembers() { return ['live']; }\n",
    );
    write_test_file(
        &tmp,
        "_migration/packages/sdk/package.json",
        r#"{ "name": "@acme/sdk", "exports": { ".": "./src/index.ts" } }"#,
    );
    write_test_file(
        &tmp,
        "_migration/packages/sdk/src/index.ts",
        "export function useProjectMembers() { return ['mig']; }\n",
    );
    write_test_file(
        &tmp,
        "web/pages/Members.tsx",
        r#"import { useProjectMembers } from '@acme/sdk';
export function LiveMembers() { return useProjectMembers(); }
"#,
    );
    write_test_file(
        &tmp,
        "_migration/legacy-web-app/src/pages/Members.tsx",
        r#"import { useProjectMembers } from '@acme/sdk';
export function LegacyMembers() { return useProjectMembers(); }
"#,
    );

    // 2. Nested Python services (without `pyproject.toml` AND with nested `pyproject.toml`) + `*.selfcheck.py`
    write_test_file(
        &tmp,
        "services/rfi/app/severity.py",
        "def normalize_rfi_severity_level(v: str) -> str:\n    return v.lower()\n",
    );
    write_test_file(
        &tmp,
        "services/rfi/app/handler.py",
        "from .severity import normalize_rfi_severity_level\n\ndef handle(v):\n    return normalize_rfi_severity_level(v)\n",
    );
    write_test_file(
        &tmp,
        "services/rfi/rfi.selfcheck.py",
        "from app.severity import normalize_rfi_severity_level\n\ndef main():\n    assert normalize_rfi_severity_level('HIGH') == 'high'\n",
    );
    write_test_file(
        &tmp,
        "services/rfi/app/sibling.selfcheck.py",
        "from severity import normalize_rfi_severity_level\n\ndef check():\n    return normalize_rfi_severity_level('LOW')\n",
    );

    // Service-root isolation: two services both define `app/utils.py:svc_helper`
    write_test_file(
        &tmp,
        "services/rfi/app/utils.py",
        "def svc_helper():\n    return 'rfi'\n",
    );
    write_test_file(
        &tmp,
        "services/rfi/app/use_util.py",
        "from app.utils import svc_helper\n\ndef run_rfi():\n    return svc_helper()\n",
    );
    write_test_file(
        &tmp,
        "services/intel/pyproject.toml",
        "[project]\nname = \"intel\"\n",
    );
    write_test_file(
        &tmp,
        "services/intel/app/utils.py",
        "def svc_helper():\n    return 'intel'\n",
    );
    write_test_file(
        &tmp,
        "services/intel/app/use_util.py",
        "from app.utils import svc_helper\n\ndef run_intel():\n    return svc_helper()\n",
    );

    // 3. Python function-local imports: backslash, no-space parens, non-__init__ facade re-export, & value-passed fn
    write_test_file(
        &tmp,
        "services/intel/app/pdf_impl.py",
        "def generate_pdf_response(data):\n    return b'pdf'\n",
    );
    // Decoy copy in another service so global fallback cannot mask broken imports
    write_test_file(
        &tmp,
        "services/other/app/pdf_impl.py",
        "def generate_pdf_response(data):\n    return b'other'\n",
    );
    write_test_file(
        &tmp,
        "services/intel/app/pdf_facade.py",
        "from .pdf_impl import generate_pdf_response\n",
    );
    write_test_file(
        &tmp,
        "services/intel/app/c_backslash.py",
        "def run_bs():\n    from .pdf_impl import \\\n        generate_pdf_response\n    return generate_pdf_response({})\n",
    );
    write_test_file(
        &tmp,
        "services/intel/app/c_nospace.py",
        "def run_ns():\n    from .pdf_impl import(generate_pdf_response)\n    return generate_pdf_response({})\n",
    );
    write_test_file(
        &tmp,
        "services/intel/app/c_facade_alias.py",
        "def run_fa():\n    from .pdf_facade import generate_pdf_response as make_pdf\n    return make_pdf({})\n",
    );
    write_test_file(
        &tmp,
        "services/intel/app/c_to_thread.py",
        "import asyncio\n\nasync def run_async(data):\n    from .pdf_impl import generate_pdf_response\n    return await asyncio.to_thread(generate_pdf_response, data)\n",
    );

    ripgraph::index_repo(tmp.path(), 10, true).unwrap();

    // Verify per-app `@/*` isolation (live vs migration) + inherited `@shared/*` from `extends`
    let imp_live_co = ripgraph::run_impact(
        tmp.path(),
        "web/hooks/useCompany.ts:useCompany",
        None,
        2,
        10,
        3000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_live_co.contains("coverage=\"exact\"")
            && imp_live_co.contains("prod_hop1=\"1\"")
            && imp_live_co.contains("web/pages/Dashboard.tsx")
            && !imp_live_co.contains("LegacyPage.tsx"),
        "Live web/hooks/useCompany.ts should link ONLY to web/pages/Dashboard.tsx:\n{}",
        imp_live_co
    );

    let imp_mig_co = ripgraph::run_impact(
        tmp.path(),
        "_migration/legacy-web-app/src/hooks/useCompany.ts:useCompany",
        None,
        2,
        10,
        3000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_mig_co.contains("coverage=\"exact\"")
            && imp_mig_co.contains("prod_hop1=\"1\"")
            && imp_mig_co.contains("_migration/legacy-web-app/src/pages/LegacyPage.tsx")
            && !imp_mig_co.contains("Dashboard.tsx"),
        "Migration useCompany should link ONLY to _migration/legacy-web-app/src/pages/LegacyPage.tsx:\n{}",
        imp_mig_co
    );

    let imp_shared = ripgraph::run_impact(
        tmp.path(),
        "formatShared",
        None,
        2,
        10,
        3000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_shared.contains("coverage=\"exact\"")
            && imp_shared.contains("prod_hop1=\"1\"")
            && imp_shared.contains("_migration/legacy-web-app/src/pages/LegacyPage.tsx"),
        "Inherited `@shared/*` from `tsconfig.base.json` via `extends` should resolve:\n{}",
        imp_shared
    );

    // Verify duplicate workspace packages bind to their nearest copy
    let imp_live_sdk = ripgraph::run_impact(
        tmp.path(),
        "packages/sdk/src/index.ts:useProjectMembers",
        None,
        2,
        10,
        3000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_live_sdk.contains("web/pages/Members.tsx") && !imp_live_sdk.contains("LegacyMembers"),
        "packages/sdk should link to web/pages/Members.tsx, not migration:\n{}",
        imp_live_sdk
    );
    let imp_mig_sdk = ripgraph::run_impact(
        tmp.path(),
        "_migration/packages/sdk/src/index.ts:useProjectMembers",
        None,
        2,
        10,
        3000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_mig_sdk.contains("_migration/legacy-web-app/src/pages/Members.tsx")
            && !imp_mig_sdk.contains("LiveMembers"),
        "_migration/packages/sdk should link to _migration/legacy-web-app/src/pages/Members.tsx:\n{}",
        imp_mig_sdk
    );

    // Verify `*.selfcheck.py` (both `from app.severity` and sibling `from severity`) link cleanly
    let imp_sev = ripgraph::run_impact(
        tmp.path(),
        "normalize_rfi_severity_level",
        None,
        2,
        10,
        3000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_sev.contains("coverage=\"exact\"")
            && imp_sev.contains("prod_hop1=\"3\"")
            && imp_sev.contains("services/rfi/app/handler.py")
            && imp_sev.contains("services/rfi/rfi.selfcheck.py")
            && imp_sev.contains("services/rfi/app/sibling.selfcheck.py"),
        "Expected all 3 callers (handler + both *.selfcheck.py) to link with exact coverage:\n{}",
        imp_sev
    );

    // Verify Python service-root isolation (`services/rfi` vs `services/intel` both having `app/utils.py`)
    let imp_intel_util = ripgraph::run_impact(
        tmp.path(),
        "services/intel/app/utils.py:svc_helper",
        None,
        2,
        10,
        3000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_intel_util.contains("services/intel/app/use_util.py")
            && !imp_intel_util.contains("services/rfi/app/use_util.py"),
        "services/intel/app/utils.py must link ONLY to services/intel/app/use_util.py:\n{}",
        imp_intel_util
    );

    // Verify all 4 Python function-local import callers (backslash, no-space paren, non-__init__ facade alias, asyncio.to_thread value ref)
    let imp_pdf = ripgraph::run_impact(
        tmp.path(),
        "services/intel/app/pdf_impl.py:generate_pdf_response",
        None,
        2,
        10,
        3000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_pdf.contains("coverage=\"exact\"")
            && imp_pdf.contains("prod_hop1=\"4\"")
            && imp_pdf.contains("services/intel/app/c_backslash.py")
            && imp_pdf.contains("services/intel/app/c_nospace.py")
            && imp_pdf.contains("services/intel/app/c_facade_alias.py")
            && imp_pdf.contains("services/intel/app/c_to_thread.py"),
        "Expected all 4 Python function-local import callers (including facade alias & asyncio.to_thread value ref):\n{}",
        imp_pdf
    );

    // Decoy copy in `services/other` must have 0 callers (no low_conf_global leak!)
    let imp_other_pdf = ripgraph::run_impact(
        tmp.path(),
        "services/other/app/pdf_impl.py:generate_pdf_response",
        None,
        2,
        10,
        3000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_other_pdf.contains("prod_hop1=\"0\""),
        "Decoy copy services/other/app/pdf_impl.py:generate_pdf_response must have 0 callers:\n{}",
        imp_other_pdf
    );

    // Verify config_fingerprint detects edits to nested tsconfig.json
    let fp_before = ripgraph::resolver::config_fingerprint(tmp.path());
    write_test_file(
        &tmp,
        "_migration/legacy-web-app/tsconfig.json",
        r#"{ "extends": "../../tsconfig.base.json", "compilerOptions": { "paths": { "@/*": ["./src/*"], "@alt/*": ["./src/*"] } } }"#,
    );
    let fp_after = ripgraph::resolver::config_fingerprint(tmp.path());
    assert_ne!(
        fp_before, fp_after,
        "config_fingerprint must change when nested tsconfig.json is edited"
    );
}

#[test]
fn v0125_batch3_sqlite_subgraph_parity_stdin_jsonl_and_budget_per_symbol() {
    let tmp = TempDir::new().unwrap();

    // Create a 4-hop chain plus 50 unrelated decoy files to prove SQLite subgraph loading
    // does NOT load the whole repo while preserving 100% parity with full-graph `impact`.
    write_test_file(
        &tmp,
        "src/core.ts",
        "export interface CoreResult { ok: boolean; }\nexport function normalizeEmail(raw: string): CoreResult { return { ok: raw.includes('@') }; }\n",
    );
    write_test_file(
        &tmp,
        "src/service.ts",
        "import { normalizeEmail } from './core';\nexport function registerUser(e: string) { return normalizeEmail(e); }\n",
    );
    write_test_file(
        &tmp,
        "src/controller.ts",
        "import { registerUser } from './service';\nexport function handleSignup(e: string) { return registerUser(e); }\n",
    );
    write_test_file(
        &tmp,
        "src/entrypoint.ts",
        "import { handleSignup } from './controller';\nexport function bootServer() { return handleSignup('a@b.com'); }\n",
    );
    for i in 0..50 {
        write_test_file(
            &tmp,
            &format!("src/decoy_{:02}.ts", i),
            &format!(
                "export function decoyFn{}(x: number) {{ return x + {}; }}\n",
                i, i
            ),
        );
    }

    ripgraph::index_repo(tmp.path(), 10, true).unwrap();

    // 1. Subgraph size vs full DB + 100% parity with full-graph `compute_impact`
    let store = GraphStore::open(tmp.path()).unwrap();
    let (total_files, total_syms, _) = store.counts().unwrap();
    assert!(total_files >= 54 && total_syms >= 55);

    let full_graph = CodeGraph::build(
        store.all_files().unwrap(),
        store.all_symbols().unwrap(),
        store.all_edges().unwrap(),
    )
    .with_raw_calls(store.raw_calls().unwrap());
    let sub_graph = store
        .load_impact_subgraph("normalizeemail", 3, ImpactDirection::Callers)
        .unwrap();

    assert!(
        sub_graph.files.len() <= 8 && sub_graph.symbols.len() <= 12,
        "Subgraph must load only reachable neighborhood, got {} files / {} symbols out of {}/{}",
        sub_graph.files.len(),
        sub_graph.symbols.len(),
        total_files,
        total_syms
    );

    let full_rep = full_graph.compute_impact("normalizeemail", 3).unwrap();
    let sub_rep = sub_graph.compute_impact("normalizeemail", 3).unwrap();
    assert_eq!(sub_rep.target.id, full_rep.target.id);
    assert_eq!(sub_rep.prod_hop1_count, full_rep.prod_hop1_count);
    assert_eq!(sub_rep.hop1_callers.len(), full_rep.hop1_callers.len());
    assert_eq!(sub_rep.hop2_callers.len(), full_rep.hop2_callers.len());
    assert_eq!(sub_rep.hop3_callers.len(), full_rep.hop3_callers.len());
    assert_eq!(sub_rep.coverage, full_rep.coverage);
    assert_eq!(sub_rep.name_only_callers, full_rep.name_only_callers);
    assert_eq!(
        sub_rep.hop1_callers.iter().filter(|c| c.name_only).count(),
        full_rep.hop1_callers.iter().filter(|c| c.name_only).count()
    );
    assert_eq!(sub_rep.related_types.len(), full_rep.related_types.len());

    // 2. Streaming batch mode (`--stdin` JSONL): handles missing symbol cleanly without aborting batch
    let mut buf: Vec<u8> = Vec::new();
    let batch_queries = vec![
        "src/core.ts:normalizeEmail".to_string(),
        "nonexistentSymbolXYZ".to_string(),
        "src/service.ts:registerUser".to_string(),
    ];
    ripgraph::run_impact_stream(
        tmp.path(),
        &batch_queries,
        None,
        2,
        10,
        2000,
        ClassifierBackend::None,
        OutputFormat::Json,
        false,
        false,
        ImpactDirection::Callers,
        &mut buf,
    )
    .unwrap();
    let jsonl = String::from_utf8(buf).unwrap();
    let lines: Vec<&str> = jsonl.lines().collect();
    assert_eq!(lines.len(), 3, "Expected 3 JSONL lines, got:\n{}", jsonl);
    let v0: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
    let v1: serde_json::Value = serde_json::from_str(lines[1]).unwrap();
    let v2: serde_json::Value = serde_json::from_str(lines[2]).unwrap();
    assert_eq!(v0["report"]["target"]["name"], "normalizeEmail");
    assert_eq!(v0["report"]["prod_hop1_count"], 1);
    assert!(v1["error"].as_str().unwrap_or("").contains("No symbol matching"));
    assert_eq!(v2["report"]["target"]["name"], "registerUser");
    assert_eq!(v2["report"]["prod_hop1_count"], 1);

    // 3. `--budget-per-symbol` gives each symbol its full budget instead of dividing
    let multi_xml = ripgraph::run_multi_impact_with_options(
        tmp.path(),
        &[
            "src/core.ts:normalizeEmail".to_string(),
            "src/service.ts:registerUser".to_string(),
        ],
        None,
        2,
        10,
        3500,
        true,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
        false,
        ImpactDirection::Callers,
    )
    .unwrap();
    assert!(
        multi_xml.contains("total_budget=\"7000\"") && multi_xml.contains("budget=\"3500\""),
        "Expected budget_per_symbol=true to allocate 3500 per symbol (total 7000):\n{}",
        multi_xml
    );
}

#[test]
fn v0125_batch4_force_reindex_celery_default_params_and_nested_src() {
    let tmp = TempDir::new().unwrap();

    // 1. Barrel-reexported Python clock helper used as default parameter value + typed default parameter
    write_test_file(
        &tmp,
        "api/libs/clock/time_utils.py",
        "def naive_utc_now():\n    return 'now'\n",
    );
    write_test_file(
        &tmp,
        "api/libs/clock/__init__.py",
        "from .time_utils import naive_utc_now\n__all__ = ['naive_utc_now']\n",
    );
    write_test_file(
        &tmp,
        "api/models/record.py",
        r#"from libs.clock import naive_utc_now

def make_record(clock=naive_utc_now):
    return clock()

def make_typed_record(clock: object = naive_utc_now):
    return clock()
"#,
    );

    // 2. Celery tasks invoked via `.delay(...)`, `.apply_async(...)`, `.s(...)`, and `mod.task.delay(...)`
    //    plus a regular class `Timer.delay()` that must NOT be misclassified as a Celery task.
    write_test_file(
        &tmp,
        "api/tasks/mail.py",
        r#"def send_report(user_id: int):
    return user_id

class Timer:
    def delay(self, ms: int):
        return ms
"#,
    );
    write_test_file(
        &tmp,
        "api/services/notifier.py",
        r#"from tasks.mail import send_report, Timer
from tasks import mail

def notify_direct(uid: int):
    send_report.delay(uid)

def notify_async(uid: int):
    send_report.apply_async(args=[uid], countdown=5)

def notify_sig(uid: int):
    return send_report.s(uid)

def notify_mod(uid: int):
    mail.send_report.delay(uid)

def sleep_timer():
    t = Timer()
    t.delay(10)
"#,
    );

    // 3. Python method passed by value (`executor.submit(self.process_item, item)`)
    write_test_file(
        &tmp,
        "api/services/worker.py",
        r#"class Worker:
    def process_item(self, item):
        return item

    def run_all(self, executor, items):
        return [executor.submit(self.process_item, it) for it in items]
"#,
    );

    // 4. Nested `src/` Python package WITHOUT a per-package `pyproject.toml`, imported by `api/`
    //    and constructed via `WorkflowEngine()`.
    write_test_file(
        &tmp,
        "packages/graph-core/src/graph_core/__init__.py",
        "from .engine import WorkflowEngine\n",
    );
    write_test_file(
        &tmp,
        "packages/graph-core/src/graph_core/engine.py",
        "class WorkflowEngine:\n    def run(self):\n        return True\n",
    );
    write_test_file(
        &tmp,
        "api/services/runner.py",
        r#"from graph_core.engine import WorkflowEngine

def execute_graph():
    eng = WorkflowEngine()
    return eng.run()
"#,
    );

    // Clean index followed by `--force` re-index over existing DB (must produce identical counts cleanly!)
    let stats_clean = ripgraph::index_repo(tmp.path(), 50, false).unwrap();
    let stats_force = ripgraph::index_repo(tmp.path(), 50, true).unwrap();
    assert_eq!(stats_force.files_total, stats_clean.files_total);
    assert_eq!(stats_force.symbols_total, stats_clean.symbols_total);
    assert_eq!(stats_force.edges_total, stats_clean.edges_total);

    // A: Default parameter & typed default parameter value refs (through barrel) link to `naive_utc_now`
    let imp_clock = ripgraph::run_impact(
        tmp.path(),
        "api/libs/clock/time_utils.py:naive_utc_now",
        None,
        2,
        10,
        2500,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_clock.contains("make_record") && imp_clock.contains("make_typed_record"),
        "Default and typed-default Python param refs must link to naive_utc_now:\n{}",
        imp_clock
    );

    // B: Celery `.delay()`, `.apply_async()`, `.s()`, and `mail.send_report.delay()` all link to `send_report`
    let imp_celery = ripgraph::run_impact(
        tmp.path(),
        "api/tasks/mail.py:send_report",
        None,
        2,
        10,
        2500,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_celery.contains("notify_direct")
            && imp_celery.contains("notify_async")
            && imp_celery.contains("notify_sig")
            && imp_celery.contains("notify_mod")
            && imp_celery.contains("coverage=\"exact\""),
        "All Celery task dispatch forms must resolve cleanly to send_report:\n{}",
        imp_celery
    );

    // Regular `Timer.delay` still resolves normally to `sleep_timer`
    let imp_timer = ripgraph::run_impact(
        tmp.path(),
        "api/tasks/mail.py:delay",
        None,
        2,
        10,
        2500,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_timer.contains("sleep_timer"),
        "Regular Timer.delay() must still link to sleep_timer:\n{}",
        imp_timer
    );

    // C: `executor.submit(self.process_item, it)` links to `Worker::process_item`
    let imp_meth = ripgraph::run_impact(
        tmp.path(),
        "api/services/worker.py:process_item",
        None,
        2,
        10,
        2500,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_meth.contains("run_all"),
        "self.process_item passed to executor.submit must link to Worker::process_item:\n{}",
        imp_meth
    );

    // D: Constructor call `WorkflowEngine()` from nested `packages/graph-core/src/` resolves cleanly
    let imp_ctor = ripgraph::run_impact(
        tmp.path(),
        "packages/graph-core/src/graph_core/engine.py:WorkflowEngine",
        None,
        2,
        10,
        2500,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_ctor.contains("execute_graph") && imp_ctor.contains("coverage=\"exact\""),
        "Constructor call on class from nested src/ package must resolve cleanly:\n{}",
        imp_ctor
    );
}

#[test]
fn v0125_batch5_static_class_impact_py_decorators_dead_and_go_same_pkg_cycles() {
    let tmp = TempDir::new().unwrap();

    // 1. Python static/class method calls (`TidbService.create_tidb()`, `TidbService.delete_tidb()`)
    //    must show up when running `impact TidbService`!
    write_test_file(
        &tmp,
        "api/services/tidb_service.py",
        r#"class TidbService:
    @staticmethod
    def create_tidb(name: str):
        return name

    @classmethod
    def delete_tidb(cls, name: str):
        return cls.create_tidb(name)
"#,
    );
    write_test_file(
        &tmp,
        "api/controllers/cluster.py",
        r#"from services.tidb_service import TidbService

def handle_create():
    return TidbService.create_tidb("main")

def handle_delete():
    return TidbService.delete_tidb("main")
"#,
    );

    // 2. Python framework-registered callbacks must NOT be flagged by `dead`, while truly dead
    //    helpers (`_truly_dead_helper`) MUST still be reported.
    write_test_file(
        &tmp,
        "api/app/handlers.py",
        r#"class UserSchema:
    @field_validator("email")
    def validate_email(cls, v):
        return v

    @model_validator(mode="after")
    def check_model(self):
        return self

    @computed_field
    @property
    def display_name(self):
        return "user"

@app.errorhandler(404)
def handle_not_found(err):
    return err

@app.after_request
def attach_headers(resp):
    return resp

@router.get("/health")
def health_check():
    return {"ok": True}

@event.listens_for(UserSchema, "load")
def on_load_event(target, ctx):
    return target

@pytest.fixture(autouse=True)
def auto_setup():
    pass

def _truly_dead_helper():
    return 42
"#,
    );

    // 3. Go sibling files in the same package (`pkg/server/a.go` <-> `pkg/server/b.go`) must NOT
    //    be flagged as a file-level circular dependency!
    write_test_file(&tmp, "go.mod", "module example.com/demo\n\ngo 1.22\n");
    write_test_file(
        &tmp,
        "pkg/server/a.go",
        r#"package server

func StartServer() string {
    return buildConfig()
}

func serverVersion() string {
    return "1.0"
}
"#,
    );
    write_test_file(
        &tmp,
        "pkg/server/b.go",
        r#"package server

func buildConfig() string {
    return serverVersion()
}
"#,
    );

    ripgraph::index_repo(tmp.path(), 50, false).unwrap();

    // A: `impact TidbService` must surface both `handle_create` and `handle_delete` (static/class method callers)
    let imp_cls = ripgraph::run_impact(
        tmp.path(),
        "api/services/tidb_service.py:TidbService",
        None,
        2,
        10,
        2500,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_cls.contains("handle_create")
            && imp_cls.contains("handle_delete")
            && imp_cls.contains("api/controllers/cluster.py"),
        "impact on a class must include explicit static/class method callers (TidbService.method()):\n{}",
        imp_cls
    );

    // B: `dead` must skip all framework-registered Python callbacks while still catching `_truly_dead_helper`
    let dead = ripgraph::run_dead_with_limit(
        tmp.path(),
        None,
        true,
        None,
        0,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        !dead.contains("validate_email")
            && !dead.contains("check_model")
            && !dead.contains("display_name")
            && !dead.contains("handle_not_found")
            && !dead.contains("attach_headers")
            && !dead.contains("health_check")
            && !dead.contains("on_load_event")
            && !dead.contains("auto_setup")
            && dead.contains("_truly_dead_helper"),
        "dead must exclude framework-registered Python callbacks while keeping truly unused helpers:\n{}",
        dead
    );

    // C: `cycles` at file level must NOT report same-package Go files as a cycle
    let cyc = ripgraph::run_cycles(tmp.path(), "file", OutputFormat::Xml, false).unwrap();
    assert!(
        cyc.contains("count=\"0\"") && !cyc.contains("pkg/server/a.go"),
        "Same-package Go sibling files must never be flagged as a file-level cycle:\n{}",
        cyc
    );
}

#[test]
fn v0125_batch6_sync_restored_file_py_override_hooks_and_comparison_refs() {
    let tmp = TempDir::new().unwrap();

    write_test_file(
        &tmp,
        "api/clock.py",
        "def naive_utc_now():\n    return 'now'\n",
    );
    write_test_file(
        &tmp,
        "api/tasks.py",
        "def send_report(payload):\n    return payload\n",
    );
    write_test_file(
        &tmp,
        "api/hooks.py",
        r#"from typing import override
from clock import naive_utc_now
import tasks as task_mod

class CustomClient:
    @override
    def _set_http_client(self, client):
        return client

def build_view():
    @after_this_request
    def add_cookie(resp):
        return resp
    return add_cookie

@bp.after_app_request
def track_response(resp):
    return resp

@register_handler(ValueError)
def handle_value_err(err):
    return err

def check_refs(svc):
    assert svc._now is naive_utc_now
    return task_mod.send_report.run({"ok": True})

def _truly_unused_fn():
    return 1
"#,
    );

    // Initialize a real git repo and commit baseline files
    let run_git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(tmp.path())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run_git(&["init"]);
    run_git(&["config", "user.email", "test@example.com"]);
    run_git(&["config", "user.name", "Test User"]);
    run_git(&["add", "."]);
    run_git(&["commit", "-m", "initial"]);

    ripgraph::index_repo(tmp.path(), 50, false).unwrap();

    // 1. Add a temporary function, sync it in, then restore the file via `git checkout --`
    //    and verify `sync` re-reads the restored file and removes the deleted function!
    let clock_path = tmp.path().join("api/clock.py");
    std::fs::write(
        &clock_path,
        "def naive_utc_now():\n    return 'now'\n\ndef temp_phantom_fn():\n    return 999\n",
    )
    .unwrap();
    let st_dirty = ripgraph::sync_files(tmp.path(), &[]).unwrap();
    assert_eq!(st_dirty.files_parsed, 1, "Dirty edit must be parsed by sync");
    let q_dirty = ripgraph::run_query(
        tmp.path(),
        "temp_phantom_fn",
        1500,
        1,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        q_dirty.contains("name=\"temp_phantom_fn\""),
        "temp_phantom_fn should be indexed after dirty sync:\n{}",
        q_dirty
    );

    run_git(&["checkout", "--", "api/clock.py"]);
    let st_restored = ripgraph::sync_files(tmp.path(), &[]).unwrap();
    assert_eq!(
        st_restored.files_parsed, 1,
        "Restoring file via git checkout must be detected and re-parsed by sync"
    );
    let q_restored = ripgraph::run_query(
        tmp.path(),
        "temp_phantom_fn",
        1500,
        1,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        !q_restored.contains("name=\"temp_phantom_fn\""),
        "temp_phantom_fn must disappear from index after git checkout + sync:\n{}",
        q_restored
    );

    // Subsequent clean no-op sync parses 0 files
    let st_noop = ripgraph::sync_files(tmp.path(), &[]).unwrap();
    assert_eq!(st_noop.files_parsed, 0);

    // 2. `@override`, `@after_this_request`, `@bp.after_app_request`, `@register_handler`
    //    must be excluded from `dead`, while `_truly_unused_fn` is still reported!
    let dead = ripgraph::run_dead_with_limit(
        tmp.path(),
        None,
        true,
        None,
        0,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        !dead.contains("_set_http_client")
            && !dead.contains("add_cookie")
            && !dead.contains("track_response")
            && !dead.contains("handle_value_err")
            && dead.contains("_truly_unused_fn"),
        "dead must exclude @override/@after_this_request/@after_app_request/@register_handler:\n{}",
        dead
    );

    // 3. `assert svc._now is naive_utc_now` and `task_mod.send_report.run(...)` link cleanly!
    let imp_clock = ripgraph::run_impact(
        tmp.path(),
        "api/clock.py:naive_utc_now",
        None,
        2,
        10,
        2500,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_clock.contains("check_refs"),
        "assert svc._now is naive_utc_now must link to naive_utc_now:\n{}",
        imp_clock
    );

    let imp_task = ripgraph::run_impact(
        tmp.path(),
        "api/tasks.py:send_report",
        None,
        2,
        10,
        2500,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(
        imp_task.contains("check_refs"),
        "task_mod.send_report.run(...) must link to send_report:\n{}",
        imp_task
    );
}

#[test]
fn v0130_tier1_sqlite_dead_cycles_parity_and_tier2_scoped_sync_exactness() {
    use ripgraph::graph::CodeGraph;
    use ripgraph::store::GraphStore;
    use std::collections::{BTreeSet, HashMap};

    let tmp = TempDir::new().unwrap();
    let run_git = |args: &[&str]| {
        let ok = std::process::Command::new("git")
            .args(args)
            .current_dir(tmp.path())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        assert!(ok, "git {:?} failed", args);
    };

    // Multi-language repo with TS barrel, Python inheritance + calls, Go same-package,
    // RouteLink shared literal, a file cycle, and unused/test-only symbols.
    write_test_file(
        &tmp,
        "web/v1.ts",
        "export function formatLabel(x: string): string { return x.trim(); }\nexport function altHelper(x: string): string { return x.toUpperCase(); }\n",
    );
    write_test_file(
        &tmp,
        "web/v2.ts",
        "export function formatLabel(x: string): string { return '[' + x + ']'; }\n",
    );
    write_test_file(
        &tmp,
        "web/index.ts",
        "export { formatLabel, altHelper } from './v1';\n",
    );
    write_test_file(
        &tmp,
        "web/app.ts",
        r#"
import { formatLabel } from './index';
import { cycleB } from './cycle_b';
export const API_URL = "/api/v1/orders/sync";
export function renderApp(name: string): string {
    return formatLabel(name) + cycleB();
}
function unusedInternalTs(): number { return 7; }
"#,
    );
    write_test_file(
        &tmp,
        "web/cycle_b.ts",
        r#"
import { renderApp } from './app';
export function cycleB(): string { return renderApp.name; }
"#,
    );
    write_test_file(
        &tmp,
        "api/handler.py",
        r#"
ROUTE = "/api/v1/orders/sync"

class BaseWorker:
    def execute(self):
        return 1

class FastWorker(BaseWorker):
    def execute(self):
        return 2

def dispatch(worker: BaseWorker):
    return worker.execute()

def _dead_py_helper():
    return 99

def _test_only_py_helper():
    return 42
"#,
    );
    write_test_file(
        &tmp,
        "tests/test_handler.py",
        r#"
from api.handler import _test_only_py_helper

def test_helper():
    assert _test_only_py_helper() == 42
"#,
    );

    run_git(&["init", "-q"]);
    run_git(&["config", "user.email", "test@example.com"]);
    run_git(&["config", "user.name", "Tester"]);
    run_git(&["add", "."]);
    run_git(&["commit", "-q", "-m", "initial commit"]);

    // Second commit touching web/v1.ts + web/app.ts together so a real `co_change` edge exists
    write_test_file(
        &tmp,
        "web/v1.ts",
        "export function formatLabel(x: string): string { return x.trim(); }\nexport function altHelper(x: string): string { return x.toUpperCase(); }\n// cochange\n",
    );
    write_test_file(
        &tmp,
        "web/app.ts",
        r#"
import { formatLabel } from './index';
import { cycleB } from './cycle_b';
export const API_URL = "/api/v1/orders/sync";
export function renderApp(name: string): string {
    return formatLabel(name) + cycleB();
}
function unusedInternalTs(): number { return 7; }
// cochange
"#,
    );
    run_git(&["add", "."]);
    run_git(&["commit", "-q", "-m", "second commit"]);

    let snap_edges = |repo: &std::path::Path| -> BTreeSet<(String, String, String, String, String, Option<usize>, String)> {
        let store = GraphStore::open(repo).unwrap();
        let files: HashMap<i64, String> = store
            .all_files()
            .unwrap()
            .into_iter()
            .map(|f| (f.id, f.path))
            .collect();
        let syms: HashMap<i64, String> = store
            .all_symbols()
            .unwrap()
            .into_iter()
            .map(|s| (s.id, s.qualified_name))
            .collect();
        store
            .all_edges()
            .unwrap()
            .into_iter()
            .map(|e| {
                (
                    files.get(&e.src_file_id).cloned().unwrap_or_default(),
                    files.get(&e.dst_file_id).cloned().unwrap_or_default(),
                    e.src_symbol_id
                        .and_then(|id| syms.get(&id).cloned())
                        .unwrap_or_default(),
                    e.dst_symbol_id
                        .and_then(|id| syms.get(&id).cloned())
                        .unwrap_or_default(),
                    e.kind.as_str().to_string(),
                    e.line,
                    e.detail.into_owned(),
                )
            })
            .collect()
    };

    // 1. Tier 1a Parity: SQLite-native `cycles` & `dead` must match full in-memory `CodeGraph` 100%!
    ripgraph::index_repo(tmp.path(), 100, true).unwrap();
    {
        let store = GraphStore::open(tmp.path()).unwrap();
        let full_graph = CodeGraph::build(
            store.all_files().unwrap(),
            store.all_symbols().unwrap(),
            store.all_edges().unwrap(),
        )
        .with_raw_calls(store.raw_calls().unwrap());

        let cyc_graph = store.load_cycles_graph().unwrap();
        assert_eq!(
            cyc_graph.find_file_cycles_with_options(false),
            full_graph.find_file_cycles_with_options(false),
            "SQLite-native file cycles must match full CodeGraph"
        );
        assert_eq!(
            cyc_graph.find_module_cycles_with_options(false),
            full_graph.find_module_cycles_with_options(false),
            "SQLite-native module cycles must match full CodeGraph"
        );

        for inc_exp in [false, true] {
            let (sql_dead, _, _, _) = store.compute_dead_code_sql(None, inc_exp, None).unwrap();
            let full_dead = full_graph.find_dead_symbols(None, inc_exp, None);
            assert_eq!(sql_dead.scanned_symbols, full_dead.scanned_symbols);
            let sql_u: Vec<String> = sql_dead
                .unused
                .iter()
                .map(|e| format!("{}:{}", e.symbol.file_path, e.symbol.qualified_name))
                .collect();
            let full_u: Vec<String> = full_dead
                .unused
                .iter()
                .map(|e| format!("{}:{}", e.symbol.file_path, e.symbol.qualified_name))
                .collect();
            assert_eq!(sql_u, full_u, "SQLite-native dead unused mismatch (inc_exp={})", inc_exp);
            let sql_t: Vec<(String, Vec<String>)> = sql_dead
                .test_only
                .iter()
                .map(|e| {
                    (
                        format!("{}:{}", e.symbol.file_path, e.symbol.qualified_name),
                        e.test_callers.clone(),
                    )
                })
                .collect();
            let full_t: Vec<(String, Vec<String>)> = full_dead
                .test_only
                .iter()
                .map(|e| {
                    (
                        format!("{}:{}", e.symbol.file_path, e.symbol.qualified_name),
                        e.test_callers.clone(),
                    )
                })
                .collect();
            assert_eq!(sql_t, full_t, "SQLite-native dead test_only mismatch (inc_exp={})", inc_exp);
        }
    }

    // Helper: after a scoped `sync_files`, compare the edge snapshot against a fresh `--force` build!
    let assert_scoped_matches_full = |label: &str| {
        let st = ripgraph::sync_files(tmp.path(), &[]).unwrap();
        assert!(
            st.files_parsed > 0 || st.files_removed > 0,
            "{}: expected sync to parse or remove at least 1 file",
            label
        );
        let scoped_edges = snap_edges(tmp.path());
        // Verify co_change edges were preserved during scoped sync
        assert!(
            scoped_edges.iter().any(|e| e.4 == "co_change"),
            "{}: scoped sync must preserve existing co_change edges",
            label
        );
        ripgraph::index_repo(tmp.path(), 300, true).unwrap();
        let full_edges = snap_edges(tmp.path());
        assert_eq!(
            scoped_edges, full_edges,
            "{}: scoped sync edge set diverged from clean full index!",
            label
        );
    };

    // 2a. Barrel re-export reroute (`web/index.ts` switches `formatLabel` from `./v1` to `./v2`)
    write_test_file(
        &tmp,
        "web/index.ts",
        "export { formatLabel } from './v2';\nexport { altHelper } from './v1';\n",
    );
    assert_scoped_matches_full("barrel_reroute");

    // 2b. Caller edit (`web/app.ts` switches call from `formatLabel` to `altHelper` + changes RouteLink)
    write_test_file(
        &tmp,
        "web/app.ts",
        r#"
import { altHelper } from './index';
import { cycleB } from './cycle_b';
export const API_URL = "/api/v2/other/route";
export function renderApp(name: string): string {
    return altHelper(name) + cycleB();
}
function unusedInternalTs(): number { return 7; }
"#,
    );
    assert_scoped_matches_full("caller_and_routelink_edit");

    // 2c. Callee edit (`api/handler.py` adds new subclass `TurboWorker(BaseWorker)` overriding `execute`)
    write_test_file(
        &tmp,
        "api/handler.py",
        r#"
ROUTE = "/api/v1/orders/sync"

class BaseWorker:
    def execute(self):
        return 1

class FastWorker(BaseWorker):
    def execute(self):
        return 2

class TurboWorker(BaseWorker):
    def execute(self):
        return 3

def dispatch(worker: BaseWorker):
    return worker.execute()

def _dead_py_helper():
    return 99

def _test_only_py_helper():
    return 42
"#,
    );
    assert_scoped_matches_full("callee_polymorphic_subclass_add");

    // 2d. Add a brand-new file + delete an existing file
    write_test_file(
        &tmp,
        "web/extra.ts",
        "import { formatLabel } from './v2';\nexport function runExtra(): string { return formatLabel('hi'); }\n",
    );
    assert_scoped_matches_full("add_new_file");

    std::fs::remove_file(tmp.path().join("web/extra.ts")).unwrap();
    assert_scoped_matches_full("delete_file");

    // 2e. Restore edited files via `git checkout -- .` and verify scoped sync restores exact baseline!
    run_git(&["checkout", "--", "."]);
    assert_scoped_matches_full("git_checkout_restore");

    // 2f. Commit-delta scoped sync: edit + commit (moving HEAD) -> `sync_files(&[], ...)` uses
    // `git diff --name-only <old_head> <cur_head>` scoped sync, matches fresh `--force` 100%,
    // and leaves a subsequent `sync_files(&[], ...)` as a 0-parsed no-op!
    write_test_file(
        &tmp,
        "web/extra_committed.ts",
        "import { formatLabel } from './index';\nexport function committedCaller(): string { return formatLabel('ok'); }\n",
    );
    run_git(&["add", "web/extra_committed.ts"]);
    run_git(&["commit", "-q", "-m", "add committed caller"]);
    let commit_sync_stats = ripgraph::sync_files(tmp.path(), &[]).unwrap();
    assert_eq!(
        commit_sync_stats.files_parsed, 1,
        "commit-delta scoped sync must parse exactly the 1 newly committed file"
    );
    let noop_after_commit = ripgraph::sync_files(tmp.path(), &[]).unwrap();
    assert_eq!(
        noop_after_commit.files_parsed, 0,
        "sync immediately after commit-delta sync must be a 0-parsed no-op"
    );
    let commit_edges = snap_edges(tmp.path());
    let _ = ripgraph::index_repo(tmp.path(), 300, true).unwrap();
    let full_after_commit_edges = snap_edges(tmp.path());
    assert_eq!(
        commit_edges, full_after_commit_edges,
        "commit-delta scoped sync edges must match fresh `index --force` 100%"
    );

    // 3. Cached `load_impact_subgraph_cached` & `run_impact_stream` parity with full-graph `compute_impact`
    let full_after_commit_store = ripgraph::store::GraphStore::open(tmp.path()).unwrap();
    let full_graph = ripgraph::graph::CodeGraph::build(
        full_after_commit_store.all_files().unwrap(),
        full_after_commit_store.all_symbols().unwrap(),
        full_after_commit_store.all_edges().unwrap(),
    )
    .with_raw_calls(full_after_commit_store.raw_calls().unwrap());
    let file_cache: std::collections::HashMap<i64, ripgraph::model::FileRecord> =
        full_after_commit_store
            .all_files()
            .unwrap()
            .into_iter()
            .map(|f| (f.id, f))
            .collect();
    for query in ["formatLabel", "execute", "renderApp"] {
        let full_rep = full_graph.compute_impact(query, 2).unwrap();
        let sub_graph = full_after_commit_store
            .load_impact_subgraph_cached(
                query,
                2,
                ripgraph::model::ImpactDirection::Callers,
                Some(&file_cache),
            )
            .unwrap();
        let sub_rep = sub_graph.compute_impact(query, 2).unwrap();
        assert_eq!(
            sub_rep.target.id, full_rep.target.id,
            "cached subgraph target mismatch for {}",
            query
        );
        assert_eq!(
            sub_rep.prod_hop1_count, full_rep.prod_hop1_count,
            "cached subgraph prod_hop1_count mismatch for {}",
            query
        );
        assert_eq!(
            sub_rep.hop2_callers.len(),
            full_rep.hop2_callers.len(),
            "cached subgraph hop2 count mismatch for {}",
            query
        );
        assert_eq!(
            sub_rep.coverage, full_rep.coverage,
            "cached subgraph coverage mismatch for {}",
            query
        );
        assert_eq!(
            sub_rep.name_only_callers, full_rep.name_only_callers,
            "cached subgraph name_only_callers mismatch for {}",
            query
        );
    }
    let mut stream_buf: Vec<u8> = Vec::new();
    ripgraph::run_impact_stream(
        tmp.path(),
        &[
            "formatLabel".to_string(),
            "execute".to_string(),
            "renderApp".to_string(),
        ],
        None,
        2,
        12,
        4000,
        ripgraph::reranker::ClassifierBackend::None,
        ripgraph::packer::OutputFormat::Json,
        false,
        false,
        ripgraph::model::ImpactDirection::Callers,
        &mut stream_buf,
    )
    .unwrap();
    let stream_text = String::from_utf8(stream_buf).unwrap();
    assert_eq!(
        stream_text.lines().count(),
        3,
        "run_impact_stream must emit 1 JSONL line per target"
    );
}

#[test]
fn v0130_python_subclass_to_string_and_ts_external_base_override_dead() {
    let tmp = TempDir::new().unwrap();
    write_test_file(
        &tmp,
        "api/models/provider_ids.py",
        r#"
class GenericProviderID:
    def __init__(self, value: str):
        self.value = value

    def to_string(self) -> str:
        return self.value

class ModelProviderID(GenericProviderID):
    pass
"#,
    );
    write_test_file(
        &tmp,
        "api/models/tool_ids.py",
        r#"
from api.models.provider_ids import GenericProviderID

class ToolProviderID(GenericProviderID):
    pass
"#,
    );
    write_test_file(
        &tmp,
        "api/data_migration.py",
        r#"
from api.models.provider_ids import ModelProviderID
from api.models.tool_ids import ToolProviderID

def migrate_ids(raw: str) -> tuple[str, str]:
    a = ModelProviderID(raw).to_string()
    b = ToolProviderID(raw).to_string()
    return a, b
"#,
    );
    write_test_file(
        &tmp,
        "web/nodes.tsx",
        r#"
import { DecoratorNode } from 'lexical';

export class QueryBlockNode extends DecoratorNode<JSX.Element> {
  decorate(): JSX.Element {
    return <div />;
  }
}

export class BaseBlockNode extends DecoratorNode<JSX.Element> {}

export class CustomBlockNode extends BaseBlockNode {
  decorate(): JSX.Element {
    return <span />;
  }
}

export class LocalBase {
  runHook(): number { return 1; }
}

export class LocalChild extends LocalBase {
  override runHook(): number { return 2; }
}

export class PlainService {
  actuallyUnusedMethod(): number { return 42; }
}

export class CustomAppError extends Error {
  deadErrorHelper(): number { return 7; }
}
"#,
    );

    ripgraph::index_repo(tmp.path(), 50, true).unwrap();

    // 1. `impact GenericProviderID::to_string` must link BOTH subclass constructor-chain callers!
    let store = ripgraph::store::GraphStore::open(tmp.path()).unwrap();
    let sub = store
        .load_impact_subgraph(
            "api/models/provider_ids.py:GenericProviderID::to_string",
            2,
            ripgraph::model::ImpactDirection::Callers,
        )
        .unwrap();
    let rep = sub
        .compute_impact("api/models/provider_ids.py:GenericProviderID::to_string", 2)
        .unwrap();
    assert_eq!(
        rep.prod_hop1_count, 2,
        "expected both ModelProviderID(raw).to_string() and ToolProviderID(raw).to_string() to link to GenericProviderID::to_string, got {:?}",
        rep.hop1_callers
            .iter()
            .map(|c| (&c.file_path, c.line))
            .collect::<Vec<_>>()
    );
    assert_eq!(rep.coverage, "exact");

    // 2. `dead --include-exported`:
    //    - Must NOT flag `GenericProviderID::to_string`
    //    - Must NOT flag 1-hop (`QueryBlockNode::decorate`) or 2-hop (`CustomBlockNode::decorate`) external Lexical overrides
    //    - Must NOT flag explicit TypeScript `override runHook()`
    //    - Must STILL flag genuinely unused `PlainService::actuallyUnusedMethod` and `CustomAppError::deadErrorHelper`
    let dead_json = ripgraph::run_dead_with_limit(
        tmp.path(),
        None,
        true,
        None,
        100,
        ripgraph::packer::OutputFormat::Json,
        false,
    )
    .unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&dead_json).unwrap();
    let unused_qnames: Vec<String> = parsed["unused"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["symbol"]["qualified_name"].as_str().unwrap().to_string())
        .collect();
    assert!(
        !unused_qnames.iter().any(|q| q == "GenericProviderID::to_string"),
        "GenericProviderID::to_string must not be flagged as dead: {:?}",
        unused_qnames
    );
    assert!(
        !unused_qnames.iter().any(|q| q == "QueryBlockNode::decorate"),
        "1-hop Lexical DecoratorNode override must not be flagged as dead: {:?}",
        unused_qnames
    );
    assert!(
        !unused_qnames.iter().any(|q| q == "CustomBlockNode::decorate"),
        "2-hop Lexical DecoratorNode override must not be flagged as dead: {:?}",
        unused_qnames
    );
    assert!(
        !unused_qnames.iter().any(|q| q == "LocalChild::runHook"),
        "explicit TS `override` method must not be flagged as dead: {:?}",
        unused_qnames
    );
    assert!(
        unused_qnames.iter().any(|q| q == "PlainService::actuallyUnusedMethod"),
        "genuinely unused PlainService::actuallyUnusedMethod must still be caught: {:?}",
        unused_qnames
    );
    assert!(
        unused_qnames.iter().any(|q| q == "CustomAppError::deadErrorHelper"),
        "custom unused method on Error subclass must still be caught: {:?}",
        unused_qnames
    );
}

#[test]
fn v0130_safer_install_dry_run_uninstall_and_index_threads() {
    let tmp = TempDir::new().unwrap();
    std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(tmp.path())
        .status()
        .unwrap();
    write_test_file(&tmp, "src/app.ts", "export function greet(): string { return 'hi'; }\n");
    write_test_file(&tmp, "CLAUDE.md", "# Existing Project Notes\nKeep me!\n");

    // 1. `--dry-run` reports planned changes and writes ZERO files
    let dry = ripgraph::setup::install_agent_setup_dry_run(
        tmp.path(),
        &["claude".to_string(), "cursor".to_string()],
        true,
        true,
        true,
    )
    .unwrap();
    assert!(dry.dry_run);
    assert_eq!(dry.updated_files, vec!["CLAUDE.md", ".cursor/rules/ripgraph.mdc"]);
    assert_eq!(dry.claude_hook.as_deref(), Some(".claude/settings.local.json"));
    assert_eq!(dry.git_hooks.len(), 3);
    assert!(dry.git_exclude_updated);
    assert!(!tmp.path().join(".cursor/rules/ripgraph.mdc").exists());
    assert!(!tmp.path().join(".claude/settings.local.json").exists());
    assert!(
        !std::fs::read_to_string(tmp.path().join("CLAUDE.md"))
            .unwrap()
            .contains("ripgraph:start")
    );

    // 2. Real install defaults to `.claude/settings.local.json` (not tracked `.claude/settings.json`)
    let inst = ripgraph::setup::install_agent_setup(
        tmp.path(),
        &["claude".to_string(), "cursor".to_string()],
        true,
    )
    .unwrap();
    assert_eq!(inst.claude_hook.as_deref(), Some(".claude/settings.local.json"));
    assert!(tmp.path().join(".claude/settings.local.json").is_file());
    assert!(!tmp.path().join(".claude/settings.json").exists());
    assert!(tmp.path().join(".cursor/rules/ripgraph.mdc").is_file());
    let _ = ripgraph::index_repo(tmp.path(), 20, true).unwrap();
    assert!(tmp.path().join(".ripgraph/index.db").is_file());

    // 3. `uninstall --dry-run` previews without deleting
    let un_dry = ripgraph::setup::uninstall_agent_setup(tmp.path(), true, true).unwrap();
    assert!(un_dry.dry_run);
    assert_eq!(un_dry.cleaned_files, vec!["CLAUDE.md"]);
    assert_eq!(un_dry.deleted_files, vec![".cursor/rules/ripgraph.mdc"]);
    assert_eq!(un_dry.removed_claude_hooks, vec![".claude/settings.local.json"]);
    assert_eq!(un_dry.removed_git_hooks.len(), 3);
    assert!(un_dry.git_exclude_cleaned);
    assert!(un_dry.index_removed);
    assert!(tmp.path().join(".claude/settings.local.json").is_file());

    // 4. Real `uninstall --remove-index` cleanly reverts EVERYTHING while preserving existing CLAUDE.md text
    let un = ripgraph::setup::uninstall_agent_setup(tmp.path(), true, false).unwrap();
    assert_eq!(un.cleaned_files, vec!["CLAUDE.md"]);
    assert_eq!(un.deleted_files, vec![".cursor/rules/ripgraph.mdc"]);
    assert_eq!(un.removed_claude_hooks, vec![".claude/settings.local.json"]);
    assert_eq!(un.removed_git_hooks.len(), 3);
    assert!(un.git_exclude_cleaned);
    assert!(un.index_removed);
    let claude_after = std::fs::read_to_string(tmp.path().join("CLAUDE.md")).unwrap();
    assert!(claude_after.contains("Existing Project Notes"));
    assert!(!claude_after.contains("ripgraph:start"));
    assert!(!tmp.path().join(".cursor/rules/ripgraph.mdc").exists());
    assert!(!tmp.path().join(".claude/settings.local.json").exists());
    assert!(!tmp.path().join(".ripgraph").exists());

    // 5. CLI `index --threads 2` and `sync --threads 2` work cleanly
    let bin = env!("CARGO_BIN_EXE_ripgraph");
    let st_idx = std::process::Command::new(bin)
        .args(["index", "--threads", "2", "--json"])
        .current_dir(tmp.path())
        .output()
        .unwrap();
    assert!(
        st_idx.status.success(),
        "index --threads 2 failed: {}",
        String::from_utf8_lossy(&st_idx.stderr)
    );
    let st_sync = std::process::Command::new(bin)
        .args(["sync", "--threads", "2", "--json"])
        .current_dir(tmp.path())
        .output()
        .unwrap();
    assert!(
        st_sync.status.success(),
        "sync --threads 2 failed: {}",
        String::from_utf8_lossy(&st_sync.stderr)
    );
}

#[test]
fn v0130_r4_nested_ts_functions() {
    let tmp = TempDir::new().unwrap();

    write_test_file(
        &tmp,
        "src/api.ts",
        r#"export function apiFetch(url: string): Promise<string> {
  return Promise.resolve(url);
}
export function loadEndpoint(url: string): Promise<string> {
  return Promise.resolve(url);
}
export function handleToggleExpand(): void {
  apiFetch('/global-toggle');
}
export function formatMeta(raw: string): string {
  return raw.trim();
}
"#,
    );

    write_test_file(
        &tmp,
        "src/FolderRow.tsx",
        r#"import React, { useCallback, useEffect, useMemo } from 'react';
import { apiFetch, formatMeta, loadEndpoint } from './api';

export function FolderRow({ id, items }: { id: string; items: string[] }) {
  const handleToggleExpand = useCallback(() => {
    formatMeta(id);
    return apiFetch(id);
  }, [id]);

  function formatMeta(x: string): string {
    return x.toUpperCase();
  }

  const handleDelay = () => {
    return formatMeta(id);
  };

  const formatItem = (s: string) => s.trim();

  const unusedLocalHandler = () => {
    return apiFetch('/fallback-owner-edge');
  };

  const derived = useMemo(() => items.map(x => x.length), [items]);
  useEffect(() => {
    const load = async () => {
      await loadEndpoint('/load-1');
    };
    load();
    setTimeout(handleDelay, 10);
  }, [id]);
  useEffect(() => {
    const load = async () => {
      await loadEndpoint('/load-2');
    };
    load();
  }, [id]);

  const obj = { pairFn: (v: number) => v + 1 };
  const mapped = items.map(formatItem);
  const bag = { handleDelay };
  return (
    <div onClick={() => console.log(derived, obj, mapped, bag)}>
      <button onClick={handleToggleExpand}>Toggle</button>
    </div>
  );
}

export function OtherRow({ id }: { id: string }) {
  const handleToggleExpand = () => {
    return id.length;
  };
  return <button onClick={handleToggleExpand}>Other</button>;
}

export class Svc {
  save(): void {}
  run(): void {
    const helper = () => {
      this.save();
    };
    helper();
  }
}

export function Tree({ depth }: { depth: number }) {
  const renderNode = () => {
    return depth > 0 ? <Tree depth={depth - 1} /> : null;
  };
  return <div>{renderNode()}</div>;
}
"#,
    );

    // Unrelated file calling `handleToggleExpand` (should NEVER link to FolderRow::handleToggleExpand)
    write_test_file(
        &tmp,
        "src/outsider.ts",
        r#"import { handleToggleExpand as fromFolder } from './FolderRow';
export function callOutsider() {
  fromFolder();
  handleToggleExpand();
}
"#,
    );

    // Test file with nested functions (MUST NOT be indexed as `@nested`)
    write_test_file(
        &tmp,
        "src/FolderRow.test.tsx",
        r#"import { FolderRow } from './FolderRow';
export function renderSuite() {
  const localTestArrow = () => 1;
  function localTestDecl() {
    return localTestArrow();
  }
  return [FolderRow, localTestDecl()];
}
"#,
    );

    let _ = ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let store = ripgraph::store::GraphStore::open(tmp.path()).unwrap();
    let full_graph = ripgraph::graph::CodeGraph::build(
        store.all_files().unwrap(),
        store.all_symbols().unwrap(),
        store.all_edges().unwrap(),
    )
    .with_raw_calls(store.raw_calls().unwrap());

    // 8. Exact symbol set check: nested allowed shapes indexed, disallowed shapes + test-file nested excluded
    let folder_syms: Vec<String> = store
        .all_symbols()
        .unwrap()
        .into_iter()
        .filter(|s| s.file_path == "src/FolderRow.tsx")
        .map(|s| s.qualified_name)
        .collect();
    for expected in [
        "FolderRow",
        "FolderRow::handleToggleExpand",
        "FolderRow::formatMeta",
        "FolderRow::handleDelay",
        "FolderRow::formatItem",
        "FolderRow::unusedLocalHandler",
        "FolderRow::load",
        "OtherRow",
        "OtherRow::handleToggleExpand",
        "Svc",
        "Svc::save",
        "Svc::run",
        "Svc::run::helper",
        "Tree",
        "Tree::renderNode",
    ] {
        assert!(
            folder_syms.iter().any(|q| q == expected),
            "expected symbol `{}` in FolderRow.tsx, got: {:?}",
            expected,
            folder_syms
        );
    }
    // Duplicate `load` must produce exactly 1 symbol
    assert_eq!(
        folder_syms.iter().filter(|q| q.as_str() == "FolderRow::load").count(),
        1,
        "duplicate nested `load` must deduplicate to 1 symbol: {:?}",
        folder_syms
    );
    // `derived` (useMemo), `obj`, `pairFn`, `mapped`, `bag` must NOT be indexed
    for forbidden in ["derived", "obj", "pairFn", "mapped", "bag"] {
        assert!(
            !folder_syms.iter().any(|q| q.ends_with(forbidden)),
            "disallowed shape `{}` should not be indexed: {:?}",
            forbidden,
            folder_syms
        );
    }
    // Test file nested functions must NOT be indexed as `@nested`, and nested arrows in tests stay unindexed
    // (while nested `function` declarations in test files preserve base behavior so test suites keep their helpers).
    let test_syms: Vec<_> = store
        .all_symbols()
        .unwrap()
        .into_iter()
        .filter(|s| s.file_path == "src/FolderRow.test.tsx")
        .collect();
    assert!(
        !test_syms
            .iter()
            .any(|s| ripgraph::model::is_nested_sig(&s.signature)),
        "test files must never contain @nested/@escaping symbols: {:?}",
        test_syms.iter().map(|s| &s.qualified_name).collect::<Vec<_>>()
    );
    assert!(
        !test_syms.iter().any(|s| s.name == "localTestArrow"),
        "nested arrow inside test file must not be indexed: {:?}",
        test_syms.iter().map(|s| &s.qualified_name).collect::<Vec<_>>()
    );

    // 1. All 4 target forms resolve + bare name loses to top-level exported `handleToggleExpand`
    for q in [
        "src/FolderRow.tsx:FolderRow::handleToggleExpand",
        "src/FolderRow.tsx:FolderRow.handleToggleExpand",
        "FolderRow.handleToggleExpand",
        "src/FolderRow.tsx:6",
    ] {
        let rep = full_graph.compute_impact(q, 2).unwrap();
        assert_eq!(
            rep.target.qualified_name, "FolderRow::handleToggleExpand",
            "query `{}` resolved to wrong symbol: {}",
            q, rep.target.qualified_name
        );
        // SQL subgraph parity check
        let sub = store
            .load_impact_subgraph(q, 2, ripgraph::model::ImpactDirection::Both)
            .unwrap();
        let sub_rep = sub.compute_impact(q, 2).unwrap();
        assert_eq!(sub_rep.target.qualified_name, rep.target.qualified_name);
        assert_eq!(sub_rep.all_hop1_files.len(), rep.all_hop1_files.len());
    }
    let bare_rep = full_graph.compute_impact("handleToggleExpand", 2).unwrap();
    assert_eq!(
        bare_rep.target.file_path, "src/api.ts",
        "bare name must prefer top-level exported function over nested locals"
    );
    assert!(
        bare_rep
            .other_matches
            .iter()
            .any(|s| s.qualified_name == "FolderRow::handleToggleExpand"),
        "nested FolderRow::handleToggleExpand should appear in other_matches: {:?}",
        bare_rep
            .other_matches
            .iter()
            .map(|s| &s.qualified_name)
            .collect::<Vec<_>>()
    );

    // 2 & 3. Isolation between FolderRow and OtherRow, and zero cross-file leakage from outsider.ts
    let f_rep = full_graph
        .compute_impact("src/FolderRow.tsx:FolderRow::handleToggleExpand", 2)
        .unwrap();
    let f_callers: Vec<String> = f_rep
        .hop1_callers
        .iter()
        .filter_map(|c| c.symbol.as_ref().map(|s| format!("{}:{}", s.file_path, s.qualified_name)))
        .collect();
    assert_eq!(
        f_callers,
        vec!["src/FolderRow.tsx:FolderRow".to_string()],
        "FolderRow::handleToggleExpand must only be called by FolderRow: {:?}",
        f_callers
    );
    let o_rep = full_graph
        .compute_impact("src/FolderRow.tsx:OtherRow::handleToggleExpand", 2)
        .unwrap();
    let o_callers: Vec<String> = o_rep
        .hop1_callers
        .iter()
        .filter_map(|c| c.symbol.as_ref().map(|s| format!("{}:{}", s.file_path, s.qualified_name)))
        .collect();
    assert_eq!(
        o_callers,
        vec!["src/FolderRow.tsx:OtherRow".to_string()],
        "OtherRow::handleToggleExpand must only be called by OtherRow: {:?}",
        o_callers
    );
    assert!(
        f_rep.unresolved_same_name.is_empty(),
        "nested target must not inherit unresolved calls from other files: {:?}",
        f_rep.unresolved_same_name
    );

    // 4. `impact apiFetch`: hop 1 includes FolderRow::handleToggleExpand & FolderRow::unusedLocalHandler; hop 2 includes FolderRow
    let api_rep = full_graph.compute_impact("src/api.ts:apiFetch", 2).unwrap();
    assert!(
        api_rep
            .hop1_callers
            .iter()
            .any(|c| c.symbol.as_ref().map(|s| s.qualified_name.as_str()) == Some("FolderRow::handleToggleExpand")),
        "apiFetch hop1 should contain FolderRow::handleToggleExpand"
    );
    assert!(
        api_rep
            .hop2_callers
            .iter()
            .any(|c| c.symbol.as_ref().map(|s| s.qualified_name.as_str()) == Some("FolderRow")),
        "apiFetch hop2 should contain FolderRow via owner edge: {:?}",
        api_rep
            .hop2_callers
            .iter()
            .filter_map(|c| c.symbol.as_ref().map(|s| s.qualified_name.clone()))
            .collect::<Vec<_>>()
    );
    let api_sub = store
        .load_impact_subgraph("src/api.ts:apiFetch", 2, ripgraph::model::ImpactDirection::Both)
        .unwrap();
    let api_sub_rep = api_sub.compute_impact("src/api.ts:apiFetch", 2).unwrap();
    assert_eq!(
        api_sub_rep.all_hop1_files.len(),
        api_rep.all_hop1_files.len(),
        "SQL subgraph vs full-graph parity for apiFetch"
    );

    // 5. Guaranteed `nested_def` owner edge for unreferenced `unusedLocalHandler`
    let edges_all = store.all_edges().unwrap();
    let sym_map: std::collections::HashMap<i64, ripgraph::model::Symbol> = store
        .all_symbols()
        .unwrap()
        .into_iter()
        .map(|s| (s.id, s))
        .collect();
    let has_nested_def = edges_all.iter().any(|e| {
        e.detail == "nested_def"
            && e.src_symbol_id
                .and_then(|id| sym_map.get(&id))
                .map(|s| s.qualified_name.as_str())
                == Some("FolderRow")
            && e.dst_symbol_id
                .and_then(|id| sym_map.get(&id))
                .map(|s| s.qualified_name.as_str())
                == Some("FolderRow::unusedLocalHandler")
    });
    assert!(
        has_nested_def,
        "unreferenced nested handler must receive a guaranteed `nested_def` owner edge"
    );

    // 6. `this.save()` inside `Svc::run::helper` resolves via `self_method`
    let has_this_save = edges_all.iter().any(|e| {
        e.detail == "self_method"
            && e.src_symbol_id
                .and_then(|id| sym_map.get(&id))
                .map(|s| s.qualified_name.as_str())
                == Some("Svc::run::helper")
            && e.dst_symbol_id
                .and_then(|id| sym_map.get(&id))
                .map(|s| s.qualified_name.as_str())
                == Some("Svc::save")
    });
    assert!(
        has_this_save,
        "this.save() inside Svc::run::helper must resolve to Svc::save via self_method"
    );

    // 7. Shadowing: `formatMeta(id)` inside `FolderRow::handleToggleExpand` links ONLY to `FolderRow::formatMeta`, NOT `src/api.ts:formatMeta`
    let api_fmt_rep = full_graph.compute_impact("src/api.ts:formatMeta", 2).unwrap();
    assert!(
        api_fmt_rep.all_hop1_files.is_empty(),
        "shadowed formatMeta in FolderRow must NOT link to src/api.ts:formatMeta: {:?}",
        api_fmt_rep.all_hop1_files
    );
    let local_fmt_rep = full_graph
        .compute_impact("src/FolderRow.tsx:FolderRow::formatMeta", 2)
        .unwrap();
    let local_fmt_callers: Vec<String> = local_fmt_rep
        .hop1_callers
        .iter()
        .filter_map(|c| c.symbol.as_ref().map(|s| s.qualified_name.clone()))
        .collect();
    assert!(
        local_fmt_callers.contains(&"FolderRow::handleToggleExpand".to_string())
            && local_fmt_callers.contains(&"FolderRow::handleDelay".to_string()),
        "local FolderRow::formatMeta must be called by sibling nested handlers: {:?}",
        local_fmt_callers
    );

    // Recursive `Tree` -> `Tree::renderNode` -> `<Tree />`: treated as self-edge in both `impact` and `dead`
    let tree_rep = full_graph.compute_impact("src/FolderRow.tsx:Tree", 2).unwrap();
    assert!(
        tree_rep.all_hop1_files.is_empty(),
        "recursive Tree::renderNode -> Tree must be treated as self-edge in impact: {:?}",
        tree_rep.all_hop1_files
    );
    let dead_sql = store.compute_dead_code_sql(None, true, None).unwrap();
    let dead_graph = full_graph.find_dead_symbols(None, true, None);
    let sql_unused: Vec<String> = dead_sql
        .0
        .unused
        .iter()
        .map(|d| format!("{}:{}", d.symbol.file_path, d.symbol.qualified_name))
        .collect();
    let graph_unused: Vec<String> = dead_graph
        .unused
        .iter()
        .map(|d| format!("{}:{}", d.symbol.file_path, d.symbol.qualified_name))
        .collect();
    assert_eq!(
        sql_unused, graph_unused,
        "SQL vs full-graph `dead --include-exported` must match exactly"
    );
    assert!(
        sql_unused.iter().any(|q| q == "src/FolderRow.tsx:Tree"),
        "recursive-only Tree should be flagged as unused with --include-exported: {:?}",
        sql_unused
    );
    assert!(
        !sql_unused.iter().any(|q| q.contains("unusedLocalHandler")),
        "nested local functions must NEVER be flagged as dead: {:?}",
        sql_unused
    );

    // 9. `map` hides nested symbols; `outline` collapses them into `(+N local: ...)`; `find` hides without `--name`
    let map_out = ripgraph::run_map(
        tmp.path(),
        None,
        2000,
        ripgraph::packer::OutputFormat::Markdown,
        false,
    )
    .unwrap();
    assert!(
        !map_out.contains("unusedLocalHandler")
            && !map_out.contains("handleDelay")
            && !map_out.contains("renderNode")
            && !map_out.contains("@nested"),
        "map should hide nested symbols and @nested markers:\n{}",
        map_out
    );
    let outline_out = ripgraph::run_outline(
        tmp.path(),
        &["src/FolderRow.tsx".to_string()],
        2000,
        ripgraph::packer::OutputFormat::Markdown,
        false,
    )
    .unwrap();
    assert!(
        outline_out.contains("local:") && !outline_out.contains("@nested"),
        "outline should collapse nested functions into (+N local: ...) without @nested:\n{}",
        outline_out
    );
    let find_no_name = full_graph.find_symbols_filtered(&ripgraph::graph::FindFilter {
        kind: None,
        path_prefix: Some("src/FolderRow.tsx"),
        name_contains: None,
        min_callers: None,
        max_callers: None,
        exported_only: false,
        unused_only: false,
        include_tests: false,
        limit: 100,
    });
    assert!(
        !find_no_name
            .iter()
            .any(|i| i.symbol.signature.starts_with("@nested ")),
        "find without --name must exclude nested symbols"
    );
    let find_with_name = full_graph.find_symbols_filtered(&ripgraph::graph::FindFilter {
        kind: None,
        path_prefix: Some("src/FolderRow.tsx"),
        name_contains: Some("handleToggleExpand"),
        min_callers: None,
        max_callers: None,
        exported_only: false,
        unused_only: false,
        include_tests: false,
        limit: 100,
    });
    assert_eq!(find_with_name.len(), 2, "find --name should locate both nested handlers");

    // 10. Tier 2 scoped sync parity: editing a nested handler must NOT trigger delta_names blow-up
    //     and must produce the exact same edge set as `index --force`!
    let orig_src = std::fs::read_to_string(tmp.path().join("src/FolderRow.tsx")).unwrap();
    let edited_src = orig_src.replace("return apiFetch(id);", "return apiFetch(id + '?v=2');");
    write_test_file(&tmp, "src/FolderRow.tsx", &edited_src);
    let _ = ripgraph::sync_files(tmp.path(), &["src/FolderRow.tsx".to_string()]).unwrap();
    let snap_edges = |st: &ripgraph::store::GraphStore| -> Vec<String> {
        let f_by_id: std::collections::HashMap<i64, String> = st
            .all_files()
            .unwrap()
            .into_iter()
            .map(|f| (f.id, f.path))
            .collect();
        let s_by_id: std::collections::HashMap<i64, String> = st
            .all_symbols()
            .unwrap()
            .into_iter()
            .map(|s| (s.id, format!("{}:{}", s.file_path, s.qualified_name)))
            .collect();
        let mut out: Vec<String> = st
            .all_edges()
            .unwrap()
            .into_iter()
            .map(|e| {
                format!(
                    "{}({}) -> {}({}) [{}|{}|L{:?}]",
                    f_by_id.get(&e.src_file_id).cloned().unwrap_or_default(),
                    e.src_symbol_id
                        .and_then(|id| s_by_id.get(&id).cloned())
                        .unwrap_or_default(),
                    f_by_id.get(&e.dst_file_id).cloned().unwrap_or_default(),
                    e.dst_symbol_id
                        .and_then(|id| s_by_id.get(&id).cloned())
                        .unwrap_or_default(),
                    e.kind.as_str(),
                    e.detail,
                    e.line,
                )
            })
            .collect();
        out.sort();
        out
    };
    let synced_edges = snap_edges(&ripgraph::store::GraphStore::open(tmp.path()).unwrap());
    let _ = ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let forced_edges = snap_edges(&ripgraph::store::GraphStore::open(tmp.path()).unwrap());
    assert_eq!(
        synced_edges, forced_edges,
        "Tier 2 scoped sync after editing a nested handler must match `index --force` identically"
    );
}

#[test]
fn v0130_r4b_memo_forward_ref_wrappers() {
    let tmp = TempDir::new().unwrap();

    write_test_file(
        &tmp,
        "src/service.ts",
        r#"export function apiA(): void {}
export function apiB(): void {}
"#,
    );

    write_test_file(
        &tmp,
        "src/Cards.tsx",
        r#"import React, { memo, forwardRef } from 'react';
import { observer } from 'mobx-react-lite';
import { apiA, apiB } from './service';

const CardA = memo((props: { label: string }) => {
  const handleClick = () => {
    apiA();
  };
  return <button onClick={handleClick}>{props.label}</button>;
});

export const CardB = React.memo(
  React.forwardRef<HTMLDivElement, { title: string }>((props, _ref) => {
    const handleClick = () => {
      apiB();
    };
    return <button onClick={handleClick}>{props.title}</button>;
  }),
);

const CardC = observer(() => {
  const onTap = () => {
    apiA();
  };
  return <div onClick={onTap} />;
});

export function Showcase() {
  return (
    <>
      <CardA label="a" />
      <CardB title="b" />
      <CardC />
    </>
  );
}
"#,
    );

    let _ = ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let store = ripgraph::store::GraphStore::open(tmp.path()).unwrap();
    let syms = store.all_symbols().unwrap();
    let graph = ripgraph::graph::CodeGraph::build(
        store.all_files().unwrap(),
        syms.clone(),
        store.all_edges().unwrap(),
    )
    .with_raw_calls(store.raw_calls().unwrap());

    // Non-exported CardA, exported CardB, non-exported CardC must all be Constant symbols
    for (name, exp_exported) in [("CardA", false), ("CardB", true), ("CardC", false)] {
        let s = syms
            .iter()
            .find(|s| s.file_path == "src/Cards.tsx" && s.qualified_name == name)
            .unwrap_or_else(|| panic!("expected wrapper component `{}` to be indexed", name));
        assert_eq!(s.kind, ripgraph::model::SymbolKind::Constant);
        assert_eq!(s.exported, exp_exported);
    }

    // Inner handlers must be properly scoped under CardA, CardB, CardC (never top-level `handleClick`!)
    assert!(
        !syms
            .iter()
            .any(|s| s.file_path == "src/Cards.tsx" && s.qualified_name == "handleClick"),
        "memo/forwardRef inner handler must not leak as top-level `handleClick`"
    );

    // CardA::handleClick must ONLY be referenced by CardA (1 caller, zero cross-linking with CardB!)
    let rep_a = graph
        .compute_impact("src/Cards.tsx:CardA::handleClick", 2)
        .unwrap();
    let callers_a: Vec<String> = rep_a
        .hop1_callers
        .iter()
        .filter_map(|c| c.symbol.as_ref().map(|s| s.qualified_name.clone()))
        .collect();
    assert_eq!(callers_a, vec!["CardA".to_string()]);

    let rep_b = graph
        .compute_impact("src/Cards.tsx:CardB::handleClick", 2)
        .unwrap();
    let callers_b: Vec<String> = rep_b
        .hop1_callers
        .iter()
        .filter_map(|c| c.symbol.as_ref().map(|s| s.qualified_name.clone()))
        .collect();
    assert_eq!(callers_b, vec!["CardB".to_string()]);

    // `impact apiB`: hop 1 = CardB::handleClick, hop 2 = CardB
    let rep_api_b = graph.compute_impact("src/service.ts:apiB", 2).unwrap();
    assert!(rep_api_b
        .hop1_callers
        .iter()
        .any(|c| c.symbol.as_ref().map(|s| s.qualified_name.as_str()) == Some("CardB::handleClick")));
    assert!(rep_api_b
        .hop2_callers
        .iter()
        .any(|c| c.symbol.as_ref().map(|s| s.qualified_name.as_str()) == Some("CardB")));
}

#[test]
fn v0130_r4_escaping_closures_test_decls_and_global_competitors() {
    let tmp = TempDir::new().unwrap();

    // 1. Escaping closures: returned directly in `{ ... }`, nested `{ context: { build, cancel } }`,
    //    and via `useMemo(() => ({ increment }), [])`.
    write_test_file(
        &tmp,
        "src/hooks/pluginUtils.ts",
        r#"export function createPluginHookUtils(plugins: string[]) {
  function getSortedPluginHooks(name: string) {
    return plugins.filter(p => p === name);
  }
  function privateHelper() {
    return plugins.length;
  }
  return { getSortedPluginHooks };
}
"#,
    );
    write_test_file(
        &tmp,
        "src/hooks/optimizer.ts",
        r#"export function prepareOptimizer() {
  function buildBundle() {
    return 'ok';
  }
  function cancelBundle() {
    return 'cancelled';
  }
  return { context: { buildBundle, cancelBundle } };
}
export function runOptimizer() {
  const { context } = prepareOptimizer();
  context.buildBundle();
  context.cancelBundle();
}
"#,
    );
    write_test_file(
        &tmp,
        "src/hooks/counter.ts",
        r#"import { useMemo } from 'react';
export function useCounter() {
  const incrementCounter = () => 1;
  return useMemo(() => ({ incrementCounter }), []);
}
"#,
    );
    write_test_file(
        &tmp,
        "src/consumer.ts",
        r#"import { createPluginHookUtils } from './hooks/pluginUtils';
import { useCounter } from './hooks/counter';

export function bootApp() {
  const utils = createPluginHookUtils(['a']);
  utils.getSortedPluginHooks('a');
  const { incrementCounter } = useCounter();
  incrementCounter();
}
"#,
    );
    // Unrelated file that does NOT import pluginUtils or counter: global fallback must NOT link!
    write_test_file(
        &tmp,
        "src/unrelated.ts",
        r#"export function unrelatedCaller() {
  getSortedPluginHooks('x');
  incrementCounter();
}
"#,
    );

    // 3. Global competitor guard:
    //    a) exported `renderWidget` + 3 nested `renderWidget`s -> blocks unique_global & low_conf_global
    //    b) 2 unexported top-level `renderUi` + 1 nested `renderUi` -> total=3 > 2, blocks low_conf_global!
    write_test_file(
        &tmp,
        "scripts/generate-icons.ts",
        r#"export function renderWidget() {
  return '<svg/>';
}
function renderUi() {
  return '<icon/>';
}
"#,
    );
    write_test_file(
        &tmp,
        "scripts/loader.ts",
        r#"function renderUi() {
  return '<doc/>';
}
"#,
    );
    write_test_file(
        &tmp,
        "src/views.tsx",
        r#"export function ViewA() {
  const renderWidget = () => 1;
  const renderUi = () => 1;
  return renderWidget() + renderUi();
}
export function ViewB() {
  const renderWidget = () => 2;
  return renderWidget();
}
export function ViewC() {
  const renderWidget = () => 3;
  return renderWidget();
}
"#,
    );

    // 2. Test file with nested `function` declaration inside `describe(...)` (must survive!)
    //    plus bare `renderWidget()` / `renderUi()` calls that must NOT link via global fallback.
    write_test_file(
        &tmp,
        "src/app.spec.ts",
        r#"describe('app suite', () => {
  function buildFixture() {
    return { ok: true };
  }
  it('uses fixture and external render', () => {
    const f = buildFixture();
    renderWidget(f);
    renderUi(f);
  });
});
"#,
    );

    let _ = ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let store = ripgraph::store::GraphStore::open(tmp.path()).unwrap();
    let syms = store.all_symbols().unwrap();
    let graph = ripgraph::graph::CodeGraph::build(
        store.all_files().unwrap(),
        syms.clone(),
        store.all_edges().unwrap(),
    )
    .with_raw_calls(store.raw_calls().unwrap());

    // Verify escaping vs strictly-local markers
    let escaping_hook = syms
        .iter()
        .find(|s| s.qualified_name == "createPluginHookUtils::getSortedPluginHooks")
        .expect("getSortedPluginHooks should be indexed");
    assert!(
        escaping_hook.signature.starts_with("@escaping "),
        "returned nested function must be tagged @escaping: {}",
        escaping_hook.signature
    );
    let private_helper = syms
        .iter()
        .find(|s| s.qualified_name == "createPluginHookUtils::privateHelper")
        .expect("privateHelper should be indexed");
    assert!(
        private_helper.signature.starts_with("@nested "),
        "non-returned nested function must stay @nested: {}",
        private_helper.signature
    );

    // Regression 1 assertions:
    // a) consumer.ts links to createPluginHookUtils::getSortedPluginHooks & useCounter::incrementCounter
    // b) unrelated.ts does NOT link to either (no global leak!)
    let rep_hooks = graph
        .compute_impact("src/hooks/pluginUtils.ts:createPluginHookUtils::getSortedPluginHooks", 2)
        .unwrap();
    let hook_files: Vec<String> = rep_hooks
        .all_hop1_files
        .iter()
        .map(|f| f.file_path.clone())
        .collect();
    assert!(
        hook_files.contains(&"src/consumer.ts".to_string()),
        "importing consumer must link to escaping getSortedPluginHooks: {:?}",
        hook_files
    );
    assert!(
        !hook_files.contains(&"src/unrelated.ts".to_string()),
        "non-importing file must NEVER link to escaping closure via global tier: {:?}",
        hook_files
    );

    let rep_inc = graph
        .compute_impact("src/hooks/counter.ts:useCounter::incrementCounter", 2)
        .unwrap();
    let inc_files: Vec<String> = rep_inc
        .all_hop1_files
        .iter()
        .map(|f| f.file_path.clone())
        .collect();
    assert!(
        inc_files.contains(&"src/consumer.ts".to_string()),
        "useMemo-returned escaping closure must link from importing consumer: {:?}",
        inc_files
    );
    assert!(
        !inc_files.contains(&"src/unrelated.ts".to_string()),
        "non-importing file must not link to useCounter::incrementCounter: {:?}",
        inc_files
    );

    // Same-file nested object return `{ context: { buildBundle, cancelBundle } }`
    let rep_build = graph
        .compute_impact("src/hooks/optimizer.ts:prepareOptimizer::buildBundle", 2)
        .unwrap();
    assert!(
        rep_build
            .hop1_callers
            .iter()
            .any(|c| c.symbol.as_ref().map(|s| s.qualified_name.as_str()) == Some("runOptimizer")),
        "same-file context.buildBundle() must link to escaping prepareOptimizer::buildBundle"
    );

    // Regression 2 assertion: test-file nested `function buildFixture()` survives & is linked
    let fixture_sym = syms
        .iter()
        .find(|s| s.file_path == "src/app.spec.ts" && s.name == "buildFixture")
        .expect("nested function declaration in TS test file must not be dropped");
    assert!(
        !ripgraph::model::is_nested_sig(&fixture_sym.signature),
        "test-file function declaration must not carry @nested/@escaping marker"
    );
    let rep_fix = graph
        .compute_impact("src/app.spec.ts:buildFixture", 1)
        .unwrap();
    assert!(
        !rep_fix.hop1_callers.is_empty(),
        "call to test-file helper buildFixture() must remain linked"
    );

    // Regression 3 assertions: neither `renderWidget()` nor `renderUi()` in app.spec.ts may link globally
    let rep_render = graph
        .compute_impact("scripts/generate-icons.ts:renderWidget", 1)
        .unwrap();
    assert!(
        rep_render.all_hop1_files.is_empty(),
        "nested renderWidget twins must block junk unique_global/low_conf_global links to generate-icons.ts: {:?}",
        rep_render.all_hop1_files
    );
    let rep_render_ui = graph
        .compute_impact("scripts/generate-icons.ts:renderUi", 1)
        .unwrap();
    assert!(
        rep_render_ui.all_hop1_files.is_empty(),
        "2 unexported top-level renderUi + 1 nested renderUi must block low_conf_global links: {:?}",
        rep_render_ui.all_hop1_files
    );

    // Dead code must skip escaping closures too (parity between SQL and graph)
    let dead_sql = store.compute_dead_code_sql(None, true, None).unwrap();
    let dead_graph = graph.find_dead_symbols(None, true, None);
    let sql_u: Vec<String> = dead_sql
        .0
        .unused
        .iter()
        .map(|d| d.symbol.qualified_name.clone())
        .collect();
    let graph_u: Vec<String> = dead_graph
        .unused
        .iter()
        .map(|d| d.symbol.qualified_name.clone())
        .collect();
    assert_eq!(sql_u, graph_u);
    assert!(!sql_u.iter().any(|q| q.contains("privateHelper") || q.contains("cancelBundle")));
}

#[test]
fn v0130_r4_nested_collision_and_define_property_escape() {
    let tmp = TempDir::new().unwrap();

    // 1. Nested function colliding with a later object-literal method of the same name in the same owner
    //    (mirrors vite `rolldownScanPlugin::resolveId` & dify `createTranslationApiResolver::resolve`).
    write_test_file(
        &tmp,
        "src/resolver_api.ts",
        r#"export function resolveDeclaration(id: string) {
  return id.trim();
}

export function createApiResolver() {
  const cache = new Map<string, string>();

  function resolve(id: string): string {
    if (cache.has(id)) return cache.get(id)!;
    return resolveDeclaration(id);
  }

  return {
    resolve(id: string) {
      if (!cache.has(id)) cache.set(id, resolve(id));
      return cache.get(id)!;
    },
  };
}
"#,
    );

    // 2. Escaping closure attached via `Object.defineProperty` inside a nested proxy method
    //    (mirrors NestJS `ServerGrpc::bufferUntilDrained` + `drainBuffer`).
    write_test_file(
        &tmp,
        "src/stream_buffer.ts",
        r#"export class StreamServer {
  private bufferUntilDrained() {
    function drainBuffer() {
      return 1;
    }
    return {
      subject: {
        get(prop: string) {
          if (prop === 'asObservable') {
            return () => {
              const stream: any = {};
              Object.defineProperty(stream, drainBuffer.name, {
                value: drainBuffer,
              });
              return stream;
            };
          }
          return null;
        },
      },
    };
  }
}
"#,
    );

    write_test_file(
        &tmp,
        "src/stream_buffer.spec.ts",
        r#"import { StreamServer } from './stream_buffer';

describe('StreamServer', () => {
  it('drains buffer', () => {
    const srv = new StreamServer();
    const s = (srv as any).bufferUntilDrained().subject.get('asObservable')();
    s.drainBuffer();
  });
});
"#,
    );

    let _ = ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let store = ripgraph::store::GraphStore::open(tmp.path()).unwrap();
    let syms = store.all_symbols().unwrap();
    let edges = store.all_edges().unwrap();
    let graph = ripgraph::graph::CodeGraph::build(
        store.all_files().unwrap(),
        syms.clone(),
        edges.clone(),
    )
    .with_raw_calls(store.raw_calls().unwrap());

    // 1a. Both `resolve` symbols must exist with distinct qualified_names!
    let resolve_syms: Vec<&ripgraph::model::Symbol> = syms
        .iter()
        .filter(|s| s.file_path == "src/resolver_api.ts" && s.name == "resolve")
        .collect();
    assert_eq!(
        resolve_syms.len(),
        2,
        "Expected both nested fn and returned object method `resolve`: {:?}",
        resolve_syms
    );
    let nested_resolve = resolve_syms
        .iter()
        .find(|s| ripgraph::model::is_nested_sig(&s.signature))
        .expect("nested `resolve` must exist");
    let method_resolve = resolve_syms
        .iter()
        .find(|s| !ripgraph::model::is_nested_sig(&s.signature))
        .expect("object-literal method `resolve` must exist");
    assert_ne!(
        nested_resolve.qualified_name, method_resolve.qualified_name,
        "colliding nested function must be disambiguated from object-literal method"
    );
    assert!(
        nested_resolve
            .qualified_name
            .starts_with("createApiResolver::resolve#L"),
        "expected disambiguated nested qname, got {}",
        nested_resolve.qualified_name
    );
    assert_eq!(method_resolve.qualified_name, "createApiResolver::resolve");

    // 1b. Call to `resolveDeclaration(id)` inside nested `resolve` must be attributed to nested `resolve`,
    //     NOT to the object-literal method `createApiResolver::resolve`!
    let rep_decl = graph
        .compute_impact("src/resolver_api.ts:resolveDeclaration", 2)
        .unwrap();
    let hop1_qnames: Vec<&str> = rep_decl
        .hop1_callers
        .iter()
        .filter_map(|c| c.symbol.as_ref().map(|s| s.qualified_name.as_str()))
        .collect();
    assert!(
        hop1_qnames.contains(&nested_resolve.qualified_name.as_str()),
        "resolveDeclaration caller must be nested resolve ({}), got {:?}",
        nested_resolve.qualified_name,
        hop1_qnames
    );
    assert!(
        !hop1_qnames.contains(&"createApiResolver::resolve"),
        "resolveDeclaration must NOT be misattributed to object-literal method: {:?}",
        hop1_qnames
    );

    // 1c. Call `resolve(id)` inside the object-literal method must link to nested `resolve`!
    let rep_nested = graph
        .compute_impact(
            &format!("src/resolver_api.ts:{}", nested_resolve.start_line),
            2,
        )
        .unwrap();
    let nested_hop1: Vec<&str> = rep_nested
        .hop1_callers
        .iter()
        .filter_map(|c| c.symbol.as_ref().map(|s| s.qualified_name.as_str()))
        .collect();
    assert!(
        nested_hop1.contains(&"createApiResolver::resolve"),
        "object-literal method calling resolve(id) must link to disambiguated nested resolve: {:?}",
        nested_hop1
    );

    // 2. `Object.defineProperty(..., { value: drainBuffer })` promotes `drainBuffer` to `@escaping `
    //    and links the importing spec file's `s.drainBuffer()` call!
    let drain_sym = syms
        .iter()
        .find(|s| s.file_path == "src/stream_buffer.ts" && s.name == "drainBuffer")
        .expect("drainBuffer must be indexed");
    assert!(
        drain_sym.signature.starts_with("@escaping "),
        "Object.defineProperty value must promote drainBuffer to @escaping: {}",
        drain_sym.signature
    );
    let rep_drain = graph
        .compute_impact(&format!("src/stream_buffer.ts:{}", drain_sym.start_line), 1)
        .unwrap();
    let drain_files: Vec<&str> = rep_drain
        .all_hop1_files
        .iter()
        .map(|f| f.file_path.as_str())
        .collect();
    assert!(
        drain_files.contains(&"src/stream_buffer.spec.ts"),
        "importing spec file calling s.drainBuffer() must link to @escaping drainBuffer: {:?}",
        drain_files
    );
}

#[test]
fn perf_p1_1_bulk_fk_off_integrity_and_restore() {
    let tmp = TempDir::new().unwrap();
    write_test_file(
        &tmp,
        "src/lib.rs",
        "pub mod util;\npub fn entry() -> i32 { util::helper() }\n",
    );
    write_test_file(
        &tmp,
        "src/util.rs",
        "pub fn helper() -> i32 { 42 }\n",
    );
    let _ = ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let store = ripgraph::store::GraphStore::open(tmp.path()).unwrap();
    let (violations, fk_state) = store.foreign_key_check().unwrap();
    assert_eq!(violations, 0, "PRAGMA foreign_key_check must return 0 violations after bulk index");
    assert_eq!(fk_state, 1, "PRAGMA foreign_keys must be restored to ON (1)");
}

#[test]
fn perf_p1_2_config_scan_persists_and_revalidates_on_new_tsconfig() {
    let tmp = TempDir::new().unwrap();
    write_test_file(
        &tmp,
        "src/lib/math.ts",
        "export function addNumbers(a: number, b: number) { return a + b; }\n",
    );
    write_test_file(
        &tmp,
        "src/app.ts",
        "import { addNumbers } from '@lib/math';\nexport function runApp() { return addNumbers(1, 2); }\n",
    );

    // Initialize git repo so the clean-sync fast path and dirty-config detection both run
    let run_git = |args: &[&str]| {
        let st = std::process::Command::new("git")
            .args(args)
            .current_dir(tmp.path())
            .env("GIT_AUTHOR_NAME", "test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .status()
            .unwrap();
        assert!(st.success(), "git {:?} failed", args);
    };
    run_git(&["init", "-q"]);
    run_git(&["add", "."]);
    run_git(&["commit", "-q", "-m", "init"]);

    let _ = ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let store0 = ripgraph::store::GraphStore::open(tmp.path()).unwrap();
    assert!(
        store0.get_meta("config_files").unwrap().is_some(),
        "config_files metadata must be persisted after index"
    );

    // Now add a brand-new untracked tsconfig.json defining `@lib/*` and run `sync_files(&[])`
    write_test_file(
        &tmp,
        "tsconfig.json",
        r#"{ "compilerOptions": { "baseUrl": ".", "paths": { "@lib/*": ["src/lib/*"] } } }"#,
    );
    let _ = ripgraph::sync_files(tmp.path(), &[]).unwrap();

    let out = ripgraph::run_impact(
        tmp.path(),
        "src/lib/math.ts:addNumbers",
        None,
        1,
        10,
        2000,
        ClassifierBackend::None,
        OutputFormat::Xml,
        true,
    )
    .unwrap();
    assert!(
        out.contains("src/app.ts") && out.contains("runApp"),
        "adding a new tsconfig.json and syncing must invalidate ConfigScan and resolve @lib/* alias:\n{}",
        out
    );
}

#[test]
fn perf_p1_5_partial_edge_kind_index_and_cached_stats() {
    let tmp = TempDir::new().unwrap();
    write_test_file(
        &tmp,
        "src/a.ts",
        "export const ROUTE = '/api/v1/orders';\nexport function foo() { return 1; }\n",
    );
    write_test_file(
        &tmp,
        "src/b.ts",
        "import { foo } from './a';\nexport const ROUTE = '/api/v1/orders';\nexport function bar() { return foo(); }\n",
    );
    let _ = ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let store = ripgraph::store::GraphStore::open(tmp.path()).unwrap();

    // Verify EXPLAIN QUERY PLAN uses partial index `idx_edges_kind_rare`
    let plan_co = store
        .explain_query_plan("DELETE FROM edges WHERE kind = 1")
        .unwrap();
    assert!(
        plan_co.iter().any(|l| l.contains("idx_edges_kind_rare")),
        "DELETE WHERE kind = 1 (co_change) must use idx_edges_kind_rare: {:?}",
        plan_co
    );
    let plan_route = store
        .explain_query_plan("SELECT id FROM edges WHERE kind = 6")
        .unwrap();
    assert!(
        plan_route.iter().any(|l| l.contains("idx_edges_kind_rare")),
        "SELECT WHERE kind = 6 (route_link) must use idx_edges_kind_rare: {:?}",
        plan_route
    );

    // Trigger-maintained `edge_kind_counts` must match live `all_edges()` counts after a full
    // index, after an incremental sync (edges replaced + FK cascades), and after a file deletion.
    let check = |store: &ripgraph::store::GraphStore, label: &str| {
        let (_, _, edges_total, _, cached_kinds, _) = store.stats_summary().unwrap();
        let all = store.all_edges().unwrap();
        let mut expected: std::collections::HashMap<String, usize> =
            std::collections::HashMap::new();
        for e in &all {
            *expected.entry(e.kind.as_str().to_string()).or_insert(0) += 1;
        }
        assert_eq!(edges_total, all.len(), "{label}: total");
        assert_eq!(store.edge_count().unwrap(), all.len(), "{label}: edge_count");
        assert_eq!(store.counts().unwrap().2, all.len(), "{label}: counts");
        assert_eq!(cached_kinds, expected, "{label}: per-kind counts");
    };
    check(&store, "fresh index");
    drop(store);

    write_test_file(
        &tmp,
        "src/b.ts",
        "import { foo } from './a';\nexport const ROUTE = '/api/v1/orders';\nexport function bar() { return foo() + foo(); }\nexport function baz() { return bar(); }\n",
    );
    let _ = ripgraph::sync_files(tmp.path(), &["src/b.ts".to_string()]).unwrap();
    let store = ripgraph::store::GraphStore::open(tmp.path()).unwrap();
    check(&store, "after edit sync");
    drop(store);

    fs::remove_file(tmp.path().join("src/a.ts")).unwrap();
    let _ = ripgraph::sync_files(tmp.path(), &["src/a.ts".to_string()]).unwrap();
    let store = ripgraph::store::GraphStore::open(tmp.path()).unwrap();
    check(&store, "after delete sync");
}

/// A Python shim named after the library it wraps (`libs/orjson.py` doing `import orjson`) must
/// not leak its self-exclusion to sibling importers through the memoized module resolution.
#[test]
fn resolve_memo_is_independent_of_representative_importer() {
    let tmp = TempDir::new().unwrap();
    write_test_file(&tmp, "api/libs/orjson.py", "import orjson\n\ndef dumps(x):\n    return orjson.dumps(x)\n");
    for name in ["a", "b", "c", "d", "e", "f"] {
        write_test_file(
            &tmp,
            &format!("api/libs/{name}_store.py"),
            "import orjson\n\ndef save(x):\n    return orjson.dumps(x)\n",
        );
    }
    for _ in 0..3 {
        let _ = ripgraph::index_repo(tmp.path(), 0, true).unwrap();
        let store = ripgraph::store::GraphStore::open(tmp.path()).unwrap();
        let files = store.all_files().unwrap();
        let shim = files.iter().find(|f| f.path == "api/libs/orjson.py").unwrap().id;
        let edges = store.all_edges().unwrap();
        for name in ["a", "b", "c", "d", "e", "f"] {
            let fid = files
                .iter()
                .find(|f| f.path == format!("api/libs/{name}_store.py"))
                .unwrap()
                .id;
            assert!(
                edges.iter().any(|e| e.kind == EdgeKind::Imports
                    && e.src_file_id == fid
                    && e.dst_file_id == shim),
                "{name}_store.py must import the sibling shim api/libs/orjson.py"
            );
        }
        assert!(
            !edges.iter().any(|e| e.kind == EdgeKind::Imports
                && e.src_file_id == shim
                && e.dst_file_id == shim),
            "the shim must never import itself"
        );
    }
}

/// `@Nested` (JUnit) is a Java annotation, not ripgraph's `@nested ` closure marker: SQL filters
/// must be case-sensitive like `model::is_nested_sig`.
#[test]
fn java_junit_nested_annotation_is_not_a_nested_closure() {
    let tmp = TempDir::new().unwrap();
    write_test_file(
        &tmp,
        "src/test/java/org/x/FooTest.java",
        "package org.x;\n\nclass FooTest {\n    @Nested\n    final class WhenEmpty {\n        void works() {}\n    }\n}\n",
    );
    let _ = ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let store = ripgraph::store::GraphStore::open(tmp.path()).unwrap();
    let files = store.all_files().unwrap();
    let fids: Vec<i64> = files.iter().map(|f| f.id).collect();
    let fps = store.symbol_fingerprints_for_files(&fids).unwrap();
    let syms = store.all_symbols().unwrap();
    let nested_cls = syms.iter().find(|s| s.name == "WhenEmpty").expect("class indexed");
    if nested_cls.signature.starts_with("@Nested") {
        assert!(
            fps.iter().any(|(name, _, _, _)| name == "WhenEmpty"),
            "@Nested JUnit class must stay in API fingerprints"
        );
    }
    assert!(!ripgraph::model::is_nested_sig(&nested_cls.signature));
}

/// `route_link` labels/lines are content-determined: the lexicographically smallest shared
/// literal labels a file pair, at each file's first occurrence.
#[test]
fn route_link_label_is_smallest_shared_literal() {
    let tmp = TempDir::new().unwrap();
    write_test_file(
        &tmp,
        "src/a.py",
        "Z = \"/api/zeta/items\"\nA = \"/api/alpha/items\"\nA2 = \"/api/alpha/items\"\n",
    );
    write_test_file(
        &tmp,
        "src/b.py",
        "A = \"/api/alpha/items\"\nZ = \"/api/zeta/items\"\n",
    );
    for _ in 0..3 {
        let _ = ripgraph::index_repo(tmp.path(), 0, true).unwrap();
        let store = ripgraph::store::GraphStore::open(tmp.path()).unwrap();
        let files = store.all_files().unwrap();
        let a = files.iter().find(|f| f.path == "src/a.py").unwrap().id;
        let routes: Vec<_> = store
            .all_edges()
            .unwrap()
            .into_iter()
            .filter(|e| e.kind == EdgeKind::RouteLink)
            .collect();
        assert_eq!(routes.len(), 2, "one route_link per direction");
        for e in &routes {
            assert_eq!(e.detail.as_ref(), "/api/alpha/items");
            let want_line = if e.src_file_id == a { 2 } else { 1 };
            assert_eq!(e.line, Some(want_line));
        }
    }
}

/// `query` output must be byte-identical across runs on the same index.
#[test]
fn query_output_is_deterministic() {
    let tmp = TempDir::new().unwrap();
    for i in 0..40 {
        write_test_file(
            &tmp,
            &format!("src/mod{i}/eraser{i}.ts"),
            &format!(
                "import {{ undoStack }} from '../shared';\nexport function eraseTool{i}() {{ return undoStack(); }}\nexport function eraserUndo{i}() {{ return eraseTool{i}(); }}\n"
            ),
        );
    }
    write_test_file(&tmp, "src/shared.ts", "export function undoStack() { return 1; }\n");
    let _ = ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let run = || {
        ripgraph::run_query(
            tmp.path(),
            "add undo support to the eraser tool",
            3000,
            2,
            ClassifierBackend::None,
            OutputFormat::Xml,
            false,
        )
        .unwrap()
    };
    let first = run();
    for _ in 0..6 {
        assert_eq!(run(), first);
    }
}

#[test]
fn perf_p2_2_fts_split_db_and_crash_mismatch_rebuild() {
    let tmp = TempDir::new().unwrap();
    write_test_file(
        &tmp,
        "src/billing.ts",
        "export function calculateInvoiceTotal(subtotal: number, taxRate: number) {\n  return subtotal * (1 + taxRate);\n}\n",
    );
    write_test_file(
        &tmp,
        "src/app.ts",
        "import { calculateInvoiceTotal } from './billing';\nexport function checkout() { return calculateInvoiceTotal(100, 0.2); }\n",
    );

    let _ = ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let fts_path = ripgraph::store::resolve_fts_db_path(tmp.path());
    assert!(
        fts_path.is_file(),
        "index-fts.db must be created next to index.db: {}",
        fts_path.display()
    );

    let q1 = ripgraph::run_query(
        tmp.path(),
        "calculateInvoiceTotal",
        2000,
        2,
        ClassifierBackend::None,
        OutputFormat::Xml,
        false,
    )
    .unwrap();
    assert!(q1.contains("calculateInvoiceTotal"), "FTS query must hit split FTS DB:\n{}", q1);

    // Simulate a killed mid-index state by deleting `index-fts.db`; next auto-synced command must
    // detect the missing/mismatched FTS DB and trigger a clean automatic rebuild.
    std::fs::remove_file(&fts_path).unwrap();
    let q2 = ripgraph::run_query(
        tmp.path(),
        "calculateInvoiceTotal",
        2000,
        2,
        ClassifierBackend::None,
        OutputFormat::Xml,
        true,
    )
    .unwrap();
    assert!(
        fts_path.is_file() && q2.contains("calculateInvoiceTotal"),
        "missing index-fts.db must trigger clean rebuild:\n{}",
        q2
    );
}

#[test]
fn perf_p5_3_stat_cache_autosync_detects_edit_create_rename_delete() {
    let tmp = TempDir::new().unwrap();
    write_test_file(
        &tmp,
        "src/core.ts",
        "export function computeTax(x: number) { return x * 0.1; }\n",
    );
    write_test_file(
        &tmp,
        "src/app.ts",
        "import { computeTax } from './core';\nexport function runApp() { return computeTax(42); }\n",
    );

    let run_git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(tmp.path())
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run_git(&["init"]);
    run_git(&["config", "user.email", "test@example.com"]);
    run_git(&["config", "user.name", "Test"]);
    run_git(&["add", "."]);
    run_git(&["commit", "-m", "init"]);

    let _ = ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let store = GraphStore::open(tmp.path()).unwrap();
    assert!(!store.dir_stat_cache().unwrap().is_empty(), "dir_stats must be populated");
    assert!(
        store.file_stat_cache().unwrap().iter().all(|(_, m, sz)| *m > 0 && *sz > 0),
        "file_stat_cache must store nonzero mtime_ns and size"
    );
    drop(store);

    let run_imp = || {
        ripgraph::run_impact(
            tmp.path(),
            "computeTax",
            None,
            2,
            16,
            16,
            ClassifierBackend::None,
            OutputFormat::Xml,
            true,
        )
        .unwrap()
    };

    // 1. Clean auto-sync hits stat cache fast path and returns expected caller
    let imp0 = run_imp();
    assert!(imp0.contains("runApp"), "initial impact missing runApp:\n{}", imp0);

    // 2. Create a new file in an existing dir (`src/extra.ts`) — NTFS/OS dir mtime detects it
    std::thread::sleep(std::time::Duration::from_millis(25));
    write_test_file(
        &tmp,
        "src/extra.ts",
        "import { computeTax } from './core';\nexport function extraCaller() { return computeTax(99); }\n",
    );
    let imp1 = run_imp();
    assert!(
        imp1.contains("extraCaller"),
        "stat-cache auto-sync must detect newly created file via dir mtime:\n{}",
        imp1
    );

    // 3. Edit an existing file (`src/extra.ts`) — file mtime_ns/size detects it
    std::thread::sleep(std::time::Duration::from_millis(25));
    write_test_file(
        &tmp,
        "src/extra.ts",
        "import { computeTax } from './core';\nexport function renamedExtraCaller() { return computeTax(100); }\n",
    );
    let imp2 = run_imp();
    assert!(
        imp2.contains("renamedExtraCaller") && !imp2.contains("extraCaller"),
        "stat-cache auto-sync must detect edited file:\n{}",
        imp2
    );

    // 4. Rename `src/extra.ts` -> `src/moved.ts`
    std::thread::sleep(std::time::Duration::from_millis(25));
    std::fs::rename(tmp.path().join("src/extra.ts"), tmp.path().join("src/moved.ts")).unwrap();
    let imp3 = run_imp();
    assert!(
        imp3.contains("src/moved.ts") && !imp3.contains("src/extra.ts"),
        "stat-cache auto-sync must detect renamed file:\n{}",
        imp3
    );

    // 5. Delete `src/moved.ts`
    std::thread::sleep(std::time::Duration::from_millis(25));
    std::fs::remove_file(tmp.path().join("src/moved.ts")).unwrap();
    let imp4 = run_imp();
    assert!(
        !imp4.contains("renamedExtraCaller") && imp4.contains("runApp"),
        "stat-cache auto-sync must detect deleted file:\n{}",
        imp4
    );
}

#[test]
fn perf_p5_4_cmd_cache_hits_and_invalidates_on_edit() {
    let tmp = TempDir::new().unwrap();
    write_test_file(
        &tmp,
        "src/a.ts",
        "import { b } from './b';\nexport function a() { return b(); }\nfunction unusedHelperA() { return 1; }\n",
    );
    write_test_file(
        &tmp,
        "src/b.ts",
        "import { a } from './a';\nexport function b() { return a(); }\n",
    );
    let _ = ripgraph::index_repo(tmp.path(), 0, true).unwrap();

    let dead1 = ripgraph::run_dead(tmp.path(), None, false, None, OutputFormat::Xml, false).unwrap();
    let cyc1 = ripgraph::run_cycles(tmp.path(), "file", OutputFormat::Xml, false).unwrap();
    assert!(dead1.contains("unusedHelperA"), "dead1 missing unusedHelperA:\n{}", dead1);
    assert!(cyc1.contains("src/a.ts") && cyc1.contains("src/b.ts"), "cyc1 missing cycle:\n{}", cyc1);

    let store = GraphStore::open(tmp.path()).unwrap();
    let gen1 = store.graph_gen().unwrap();
    assert!(gen1 >= 1, "graph_gen must be >= 1 after index");
    drop(store);

    // Repeat calls return identical output from cmd_cache
    let dead2 = ripgraph::run_dead(tmp.path(), None, false, None, OutputFormat::Xml, false).unwrap();
    let cyc2 = ripgraph::run_cycles(tmp.path(), "file", OutputFormat::Xml, false).unwrap();
    assert_eq!(dead1, dead2);
    assert_eq!(cyc1, cyc2);

    // Edit file to break cycle and call `unusedHelperA` -> sync bumps graph_gen & invalidates cmd_cache
    write_test_file(
        &tmp,
        "src/a.ts",
        "import { b } from './b';\nexport function a() { return b() + unusedHelperA(); }\nfunction unusedHelperA() { return 1; }\n",
    );
    write_test_file(
        &tmp,
        "src/b.ts",
        "export function b() { return 2; }\n",
    );
    let _ = ripgraph::sync_files(
        tmp.path(),
        &["src/a.ts".to_string(), "src/b.ts".to_string()],
    )
    .unwrap();

    let store = GraphStore::open(tmp.path()).unwrap();
    let gen2 = store.graph_gen().unwrap();
    assert!(gen2 > gen1, "sync must bump graph_gen ({} -> {})", gen1, gen2);
    drop(store);

    let dead3 = ripgraph::run_dead(tmp.path(), None, false, None, OutputFormat::Xml, false).unwrap();
    let cyc3 = ripgraph::run_cycles(tmp.path(), "file", OutputFormat::Xml, false).unwrap();
    assert!(!dead3.contains("unusedHelperA"), "stale dead cache must invalidate:\n{}", dead3);
    assert!(cyc3.contains("count=\"0\""), "stale cycles cache must invalidate:\n{}", cyc3);
}

/// Case-only rename on a case-insensitive filesystem: the old spelling still "exists" through the
/// OS, so sync must drop it and index the on-disk spelling.
#[cfg(any(windows, target_os = "macos"))]
#[test]
fn sync_handles_case_only_rename() {
    let tmp = TempDir::new().unwrap();
    write_test_file(&tmp, "src/util.ts", "export function helper() { return 1; }\n");
    write_test_file(
        &tmp,
        "src/main.ts",
        "import { helper } from './util';\nexport function run() { return helper(); }\n",
    );
    let _ = ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let src = tmp.path().join("src");
    fs::rename(src.join("util.ts"), src.join("tmp_util.ts")).unwrap();
    fs::rename(src.join("tmp_util.ts"), src.join("Util.ts")).unwrap();
    let _ = ripgraph::sync_files(tmp.path(), &["src/util.ts".to_string()]).unwrap();
    let store = ripgraph::store::GraphStore::open(tmp.path()).unwrap();
    let paths: Vec<String> = store.all_files().unwrap().into_iter().map(|f| f.path).collect();
    assert!(paths.contains(&"src/Util.ts".to_string()), "{paths:?}");
    assert!(!paths.contains(&"src/util.ts".to_string()), "{paths:?}");
}

#[test]
fn pagerank_is_bit_identical_under_any_edge_order() {
    use ripgraph::model::{FileRecord, GraphEdge, Language};
    use std::borrow::Cow;
    let files: Vec<FileRecord> = (1..=40)
        .map(|i| FileRecord {
            id: i,
            path: format!("src/f{i:02}.ts"),
            language: Language::TypeScript,
            hash: String::new(),
            mtime: 0,
            line_count: 10,
            is_test: false,
            is_module: true,
        })
        .collect();
    // Irregular weights/kinds so float sums would round differently in another order.
    let kinds = [EdgeKind::Calls, EdgeKind::Imports, EdgeKind::References, EdgeKind::Inherits];
    let mut edges: Vec<GraphEdge> = Vec::new();
    for i in 1..=40i64 {
        for j in 0..7i64 {
            let d = (i * 7 + j * 13) % 40 + 1;
            edges.push(GraphEdge {
                src_file_id: i,
                dst_file_id: d,
                src_symbol_id: None,
                dst_symbol_id: None,
                kind: kinds[((i + j) % 4) as usize],
                weight: 0.35 + ((i * 31 + j * 17) % 97) as f64 / 101.0,
                line: Some(j as usize),
                detail: Cow::Borrowed(""),
            });
        }
    }
    let base = CodeGraph::compute_file_pagerank(&files, &edges, None, 0.85, 20);
    let mut rev = edges.clone();
    rev.reverse();
    let mut rot = edges.clone();
    rot.rotate_left(97);
    let mut files_rev = files.clone();
    files_rev.reverse();
    for (fs_, es) in [(&files, &rev), (&files, &rot), (&files_rev, &edges)] {
        let other = CodeGraph::compute_file_pagerank(fs_, es, None, 0.85, 20);
        assert_eq!(base.len(), other.len());
        for (k, v) in &base {
            assert_eq!(v.to_bits(), other[k].to_bits(), "rank of file {k} depends on order");
        }
    }
}

/// Inherited-method lookup returns only the nearest override: with `class AbstractUser(
/// PermissionsMixin, AbstractBaseUser)` the walk must stop at `AbstractBaseUser.save` and never add
/// `Model.save` reached through the mixin one level deeper (that depended on base order, so a
/// synced DB and a fresh index disagreed).
#[test]
fn inherited_method_stops_at_nearest_override() {
    let tmp = TempDir::new().unwrap();
    write_test_file(
        &tmp,
        "pkg/base.py",
        "class Model:\n    def save(self):\n        pass\n\n\nclass AbstractBaseUser(Model):\n    def save(self):\n        super().save()\n\n\nclass PermissionsMixin(Model):\n    def has_perm(self):\n        return True\n",
    );
    write_test_file(
        &tmp,
        "pkg/models.py",
        "from pkg.base import AbstractBaseUser, PermissionsMixin\n\n\nclass AbstractUser(PermissionsMixin, AbstractBaseUser):\n    pass\n\n\nclass User(AbstractUser):\n    pass\n",
    );
    write_test_file(
        &tmp,
        "pkg/app.py",
        "from pkg.models import User\n\n\ndef make_user():\n    user = User()\n    user.save()\n    return user\n",
    );
    let _ = ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let store = ripgraph::store::GraphStore::open(tmp.path()).unwrap();
    let files = store.all_files().unwrap();
    let app = files.iter().find(|f| f.path == "pkg/app.py").unwrap().id;
    let syms = store.all_symbols().unwrap();
    let qn = |id: Option<i64>| {
        id.and_then(|i| syms.iter().find(|s| s.id == i))
            .map(|s| s.qualified_name.clone())
            .unwrap_or_default()
    };
    let save_targets: Vec<String> = store
        .all_edges()
        .unwrap()
        .into_iter()
        .filter(|e| e.src_file_id == app && e.kind == EdgeKind::Calls && e.line == Some(6))
        .map(|e| qn(e.dst_symbol_id))
        .collect();
    assert_eq!(save_targets, vec!["AbstractBaseUser::save".to_string()]);
}

/// bm25 ties at an FTS `LIMIT` cut are chosen by content (path), never by rowid: rowids follow
/// parse-completion order, so two fresh indexes of the same tree used to keep different hits.
#[test]
fn fts_symbol_ties_at_limit_are_chosen_by_path() {
    let tmp = TempDir::new().unwrap();
    // Reverse write order so path order and creation order disagree.
    for i in (0..80).rev() {
        write_test_file(
            &tmp,
            &format!("src/m{i:02}/w.ts"),
            "export function retryWorker(x: number) {\n  return x + 1;\n}\n",
        );
    }
    let _ = ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let store = ripgraph::store::GraphStore::open(tmp.path()).unwrap();
    let hits = store
        .fts_search_symbols(&["retryworker".to_string()], 50)
        .unwrap();
    assert_eq!(hits.len(), 50);
    let syms = store.all_symbols().unwrap();
    let mut got: Vec<String> = hits
        .iter()
        .map(|(sid, _)| syms.iter().find(|s| s.id == *sid).unwrap().file_path.clone())
        .collect();
    got.sort();
    let want: Vec<String> = (0..50).map(|i| format!("src/m{i:02}/w.ts")).collect();
    assert_eq!(got, want);
}

// ---------------------------------------------------------------------------------------------
// Local-binding precision (destructured / catch / for-of / parameter locals, recursion, ES-module
// visibility, honest impact coverage).
// ---------------------------------------------------------------------------------------------

#[test]
fn prec_destructuring_pattern_locals_are_recorded() {
    let tmp = TempDir::new().unwrap();
    write_test_file(
        &tmp,
        "app/uses.ts",
        "import { useCrud } from './useCrud';\n\
const { loadConfig, k: renamedTop } = (globalThis as any).cfg;\n\
const { cjsFn } = require('./cjs');\n\
export function f({ newId, a: { deep } }: any, [first]: any[], ...rest: any[]) {\n\
  const { mutate: deleteItem, setInputs, ...others } = useCrud();\n\
  const [title, setTitle] = useState('');\n\
  for (const { itemValue } of rest) itemValue();\n\
  try { } catch (onErrorCb: any) { onErrorCb(); }\n\
  const listener = () => 1;\n\
  const { listener: _l, listener } = (globalThis as any).w;\n\
  return import('./image').then(({ encodeMeta }) => encodeMeta());\n\
}\n",
    );
    write_test_file(&tmp, "app/plain.js", "export function g({ onDone }, [x]) { onDone(x); }\n");
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let store = ripgraph::store::GraphStore::open(tmp.path()).unwrap();
    let files = store.all_files().unwrap();
    let fids: std::collections::HashMap<String, i64> =
        files.into_iter().map(|f| (f.path, f.id)).collect();
    let bindings = store.raw_bindings().unwrap();
    let tag = |path: &str, scope: &str, var: &str| -> Option<String> {
        let fid = *fids.get(path)?;
        bindings
            .get(&(fid, scope.to_string()))
            .and_then(|m| m.get(var))
            .cloned()
    };
    let u = "app/uses.ts";
    assert_eq!(tag(u, "<module>", "loadConfig").as_deref(), Some("@destr:loadConfig"));
    assert_eq!(tag(u, "<module>", "renamedTop").as_deref(), Some("@destr:k"));
    assert_eq!(tag(u, "<module>", "cjsFn"), None, "require() destructuring stays unbound");
    assert_eq!(tag(u, "f", "newId").as_deref(), Some("@param:newId"));
    assert_eq!(tag(u, "f", "deep").as_deref(), Some("@param:deep"));
    assert_eq!(tag(u, "f", "first").as_deref(), Some("@local:pattern"));
    assert_eq!(tag(u, "f", "rest").as_deref(), Some("@local:pattern"));
    assert_eq!(tag(u, "f", "deleteItem").as_deref(), Some("@destr:mutate<-useCrud"));
    assert_eq!(tag(u, "f", "setInputs").as_deref(), Some("@destr:setInputs<-useCrud"));
    assert_eq!(tag(u, "f", "others").as_deref(), Some("@local:pattern"));
    assert_eq!(tag(u, "f", "title").as_deref(), Some("@destr:[]title<-useState"));
    assert_eq!(tag(u, "f", "setTitle").as_deref(), Some("@destr:[]setTitle<-useState"));
    assert_eq!(tag(u, "f", "itemValue").as_deref(), Some("\u{1f}7-7:@local:pattern"), "holds in its loop");
    assert_eq!(tag(u, "f", "onErrorCb").as_deref(), Some("\u{1f}8-8:@local:pattern"));
    assert_eq!(tag(u, "f", "_l").as_deref(), Some("@destr:listener"));
    assert!(
        tag(u, "f", "listener").is_some_and(|t| t.starts_with("@fn:") || t == "@local"),
        "a pattern never overrides an earlier binding in the same scope: {:?}",
        tag(u, "f", "listener")
    );
    assert_eq!(tag(u, "f", "encodeMeta"), None, "import().then(({{ x }}) => ...) stays unbound");
    assert_eq!(tag("app/plain.js", "g", "onDone").as_deref(), Some("@param:onDone"));
    assert_eq!(tag("app/plain.js", "g", "x").as_deref(), Some("@local:pattern"));
}

/// (src_path, src_qname, dst_path, dst_qname, detail) for every `calls` / `references` edge.
type PrecEdge = (String, String, String, String, String);

fn prec_edges(root: &std::path::Path) -> Vec<PrecEdge> {
    let store = GraphStore::open(root).unwrap();
    let files: std::collections::HashMap<i64, String> = store
        .all_files()
        .unwrap()
        .into_iter()
        .map(|f| (f.id, f.path))
        .collect();
    let syms: std::collections::HashMap<i64, ripgraph::model::Symbol> = store
        .all_symbols()
        .unwrap()
        .into_iter()
        .map(|s| (s.id, s))
        .collect();
    let mut out: Vec<PrecEdge> = store
        .all_edges()
        .unwrap()
        .into_iter()
        .filter(|e| matches!(e.kind, EdgeKind::Calls | EdgeKind::References))
        .filter_map(|e| {
            let dst = syms.get(&e.dst_symbol_id?)?;
            let src_q = e
                .src_symbol_id
                .and_then(|id| syms.get(&id))
                .map(|s| s.qualified_name.clone())
                .unwrap_or_else(|| "<module>".to_string());
            Some((
                files.get(&e.src_file_id)?.clone(),
                src_q,
                dst.file_path.clone(),
                dst.qualified_name.clone(),
                e.detail.to_string(),
            ))
        })
        .collect();
    out.sort();
    out
}

fn prec_index(files: &[(&str, &str)]) -> (TempDir, Vec<PrecEdge>) {
    let tmp = TempDir::new().unwrap();
    for (rel, txt) in files {
        write_test_file(&tmp, rel, txt);
    }
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let edges = prec_edges(tmp.path());
    (tmp, edges)
}

fn prec_find<'a>(edges: &'a [PrecEdge], src: &str, src_q: &str, dst: &str, dst_q: &str) -> Vec<&'a PrecEdge> {
    edges
        .iter()
        .filter(|e| {
            e.0 == src && (src_q == "*" || e.1 == src_q) && e.2 == dst && (dst_q == "*" || e.3 == dst_q)
        })
        .collect()
}

fn prec_assert_absent(edges: &[PrecEdge], src: &str, src_q: &str, dst: &str, dst_q: &str) {
    let hits = prec_find(edges, src, src_q, dst, dst_q);
    assert!(hits.is_empty(), "wrong edge {}:{} -> {}:{} must not exist: {:?}", src, src_q, dst, dst_q, hits);
}

fn prec_assert_present(edges: &[PrecEdge], src: &str, src_q: &str, dst: &str, dst_q: &str, detail: Option<&str>) {
    let hits = prec_find(edges, src, src_q, dst, dst_q);
    assert!(
        !hits.is_empty(),
        "edge {}:{} -> {}:{} must exist; all edges:\n{:#?}",
        src, src_q, dst, dst_q, edges
    );
    if let Some(d) = detail {
        assert!(hits.iter().any(|e| e.4 == d), "edge {}:{} -> {}:{} must have detail {}: {:?}", src, src_q, dst, dst_q, d, hits);
    }
}

#[test]
fn prec_renamed_destructuring_does_not_link_local_name() {
    let (_t, e) = prec_index(&[
        ("a/useItems.ts", "async function deleteItem(id: string) { return id; }\nexport function useDeleteItem() {\n  return { mutate: (id: string) => deleteItem(id) };\n}\n"),
        ("b/ItemCard.tsx", "import { useDeleteItem } from '../a/useItems';\nexport function ItemCard() {\n  const { mutate: deleteItem } = useDeleteItem();\n  return deleteItem('1');\n}\n"),
    ]);
    prec_assert_absent(&e, "b/ItemCard.tsx", "ItemCard", "a/useItems.ts", "deleteItem");
    prec_assert_present(&e, "b/ItemCard.tsx", "ItemCard", "a/useItems.ts", "useDeleteItem", Some("imported_symbol"));
    prec_assert_present(&e, "a/useItems.ts", "useDeleteItem::mutate", "a/useItems.ts", "deleteItem", Some("same_file"));
}

#[test]
fn prec_use_state_setter_does_not_link_global() {
    let (_t, e) = prec_index(&[
        ("c/rename.ts", "function setTitle(x: string) { return x; }\nexport const z = () => setTitle('a');\n"),
        ("d/page.tsx", "import { useState } from 'react';\nexport function Page() {\n  const [title, setTitle] = useState('');\n  setTitle('x');\n  return title;\n}\n"),
    ]);
    prec_assert_absent(&e, "d/page.tsx", "*", "c/rename.ts", "setTitle");
    prec_assert_present(&e, "c/rename.ts", "z", "c/rename.ts", "setTitle", Some("same_file"));
}

#[test]
fn prec_destructured_prop_does_not_link_global() {
    let (_t, e) = prec_index(&[
        ("c/ids.ts", "function newId() { return 1; }\nexport const y = () => newId();\n"),
        ("d/Watch.tsx", "export function Watch({ newId }: { newId: () => number }) {\n  return newId();\n}\n"),
        ("d/watch.js", "export function watchJs({ newId }) {\n  return newId();\n}\n"),
    ]);
    prec_assert_absent(&e, "d/Watch.tsx", "*", "c/ids.ts", "newId");
    prec_assert_absent(&e, "d/watch.js", "*", "c/ids.ts", "newId");
    prec_assert_present(&e, "c/ids.ts", "y", "c/ids.ts", "newId", Some("same_file"));
}

#[test]
fn prec_extra_local_shapes_do_not_link_global() {
    let (_t, e) = prec_index(&[
        ("lib/internals.ts", "function callbackFn() { return 1; }\nfunction handleThing() { return 1; }\nfunction itemValue() { return 1; }\nfunction loadConfig() { return 1; }\nfunction onErrorCb() { return 1; }\nfunction pairValue() { return 1; }\nexport const keep = () => [callbackFn(), handleThing(), itemValue(), loadConfig(), onErrorCb(), pairValue()];\n"),
        ("app/uses.ts", "const { loadConfig } = (globalThis as any).cfg;\nexport function typedParam(callbackFn: () => number) { return callbackFn(); }\nexport function untypedParam(handleThing: any) { return handleThing(); }\nexport function forOf(items: any[]) { for (const { itemValue } of items) itemValue(); }\nexport function forOfArr(items: any[]) { for (const [, pairValue] of items) pairValue(); }\nexport function tryCatch() { try { } catch (onErrorCb: any) { onErrorCb(); } }\nexport function topLevel() { return loadConfig(); }\n"),
    ]);
    prec_assert_absent(&e, "app/uses.ts", "*", "lib/internals.ts", "*");
    for f in ["callbackFn", "handleThing", "itemValue", "loadConfig", "onErrorCb", "pairValue"] {
        prec_assert_present(&e, "lib/internals.ts", "keep", "lib/internals.ts", f, Some("same_file"));
    }
}

#[test]
fn prec_destructured_key_follows_escaping_and_exports() {
    let (_t, e) = prec_index(&[
        ("lib/useCrud.ts", "export function useCrud() {\n  const setInputs = (x: number) => x;\n  return { setInputs };\n}\n"),
        ("lib/useTransition.ts", "function useTransitionPolyfill() {\n  const startTransition = (cb: () => void) => cb();\n  return [false, startTransition] as const;\n}\nexport const useTransition = useTransitionPolyfill;\n"),
        ("lib/api.ts", "export function fetchUser(id: string) { return id; }\n"),
        ("lib/i18n.ts", "export function t(key: string) { return key; }\nexport function useI18n() { return { t }; }\n"),
        ("lib/image.ts", "export function encodeMeta(x: string) { return x; }\n"),
        // nest request-scoped-forward-ref.spec.ts: classes returned from a factory, destructured by name
        ("tests/fixture.spec.ts", "describe('scope', () => {\n  async function createFixture() {\n    class UpdateUsecase {}\n    class CreateUsecase {}\n    return { CreateUsecase, UpdateUsecase };\n  }\n  describe('inner', () => {\n    it('resolves', async () => {\n      const { CreateUsecase, UpdateUsecase } = await createFixture();\n      return [CreateUsecase, UpdateUsecase];\n    });\n  });\n});\n"),
        // dify use-metadata.ts: the hook's closure wins over a same-named export of another imported file
        ("lib/format.ts", "export function formatTime(x: number) { return String(x); }\n"),
        // dify use-plugins.ts: a renamed `mutate` from one hook must not reach another hook's
        // escaping `mutate` in the same file; an import alias of the hook still links
        ("lib/plugins.ts", "export function useInstall() { return useMutation(); }\n\
export function useRefSettings() {\n  const mutate = (x: number) => x;\n  return { mutate };\n}\n\
function useReadOnlyBase() {\n  const getReadOnly = () => true;\n  return { getReadOnly };\n}\n\
export function useReadOnly() { return useReadOnlyBase(); }\n"),
        ("app/inst.ts", "import { useInstall, useRefSettings, useReadOnly } from '../lib/plugins';\nimport { useCrud as useC } from '../lib/useCrud';\n\
export function inst() {\n  const { mutate: installOrUpdate } = useInstall();\n  installOrUpdate(1);\n}\n\
export function save() {\n  const { mutate: saveRef } = useRefSettings();\n  saveRef(2);\n}\n\
export function aliased() {\n  const { setInputs: setIn } = useC();\n  setIn(3);\n}\n\
export function wrapped() {\n  const { getReadOnly } = useReadOnly();\n  return getReadOnly();\n}\n"),
        ("lib/useTimestamp.ts", "export default function useTimestamp() {\n  const formatTime = (x: number) => String(x);\n  return { formatTime };\n}\n"),
        ("app/meta.ts", "import useTimestamp from '../lib/useTimestamp';\nimport { formatTime } from '../lib/format';\n\
export function useMeta() {\n  const { formatTime: formatTimestamp } = useTimestamp();\n  const a = formatTimestamp(1);\n  return [a, formatTime(2)];\n}\n"),
        ("app/x.ts", "import { useCrud } from '../lib/useCrud';\nimport { useTransition } from '../lib/useTransition';\nimport * as api from '../lib/api';\nimport { t, useI18n } from '../lib/i18n';\n\
export function esc() { const { setInputs } = useCrud(); setInputs(1); }\n\
export function esc2() { const { setInputs: setIn } = useCrud(); setIn(2); }\n\
export function tuple() { const [, startTransition] = useTransition(); startTransition(() => {}); }\n\
export function ns() { const { fetchUser } = api; return fetchUser('1'); }\n\
export function tr() { const { t } = useI18n(); return t('k'); }\n\
export function top() { return t('x'); }\n\
export function lazy() { return import('../lib/image').then(({ encodeMeta }) => encodeMeta('m')); }\n"),
    ]);
    prec_assert_present(&e, "app/x.ts", "esc", "lib/useCrud.ts", "useCrud::setInputs", Some("imported_file"));
    prec_assert_present(&e, "app/x.ts", "esc", "lib/useCrud.ts", "useCrud", Some("imported_symbol"));
    prec_assert_present(&e, "app/x.ts", "esc2", "lib/useCrud.ts", "useCrud::setInputs", Some("imported_file"));
    prec_assert_present(&e, "app/x.ts", "tuple", "lib/useTransition.ts", "useTransitionPolyfill::startTransition", Some("imported_file"));
    prec_assert_present(&e, "app/x.ts", "ns", "lib/api.ts", "fetchUser", None);
    prec_assert_present(&e, "app/x.ts", "tr", "lib/i18n.ts", "t", Some("imported_symbol"));
    prec_assert_present(&e, "app/x.ts", "top", "lib/i18n.ts", "t", Some("imported_symbol"));
    prec_assert_present(&e, "app/x.ts", "lazy", "lib/image.ts", "encodeMeta", None);
    prec_assert_present(&e, "app/meta.ts", "useMeta", "lib/useTimestamp.ts", "useTimestamp::formatTime", Some("imported_file"));
    prec_assert_absent(&e, "app/inst.ts", "inst", "lib/plugins.ts", "useRefSettings::mutate");
    prec_assert_present(&e, "app/inst.ts", "save", "lib/plugins.ts", "useRefSettings::mutate", Some("imported_file"));
    prec_assert_present(&e, "app/inst.ts", "aliased", "lib/useCrud.ts", "useCrud::setInputs", Some("imported_file"));
    prec_assert_present(&e, "app/inst.ts", "wrapped", "lib/plugins.ts", "useReadOnlyBase::getReadOnly", Some("imported_file"));
    // value references to destructured names follow the key to the factory's nested declarations
    let fixture_refs: Vec<_> = e
        .iter()
        .filter(|x| x.0 == "tests/fixture.spec.ts" && x.4 == "ts_value_ref")
        .map(|x| x.3.rsplit("::").next().unwrap().to_string())
        .collect();
    assert!(
        fixture_refs.contains(&"CreateUsecase".to_string()) && fixture_refs.contains(&"UpdateUsecase".to_string()),
        "{fixture_refs:?}"
    );
    // the only edge to lib/format.ts is the explicit `formatTime(2)` import call
    let fmt: Vec<_> = prec_find(&e, "app/meta.ts", "useMeta", "lib/format.ts", "formatTime");
    assert!(fmt.len() == 1 && fmt[0].4 == "imported_symbol", "{fmt:?}");
}

#[test]
fn prec_require_destructuring_keeps_cjs_link() {
    let (_t, e) = prec_index(&[
        ("g/cjs.js", "function cjsFn() { return 1; }\nmodule.exports = { cjsFn };\n"),
        ("h/use.ts", "const { cjsFn } = require('../g/cjs');\nexport function use() { cjsFn(); }\n"),
        // nest repl.ts: lazy-loading several modules at once keeps the old (name-tier) links
        ("r/assign.ts", "export function assignToObject(a: object, b: object) { return Object.assign(a, b); }\n"),
        ("r/cmds.ts", "export function defineCommands(x: object) { return x; }\n"),
        ("r/repl.ts", "export async function repl() {\n  const [{ assignToObject }, { defineCommands }] = await Promise.all([\n    import('./assign.js'),\n    import('./cmds.js'),\n  ]);\n  assignToObject({}, {});\n  defineCommands({});\n}\n"),
        // dify recorder.ts: a helper wrapping the dynamic import still loads that module
        ("w/enc.ts", "export function createEncoder() { return 1; }\n"),
        ("w/rec.ts", "declare function waitForAbort<T>(p: Promise<T>, s: AbortSignal): Promise<T>;\n\
export async function rec(signal: AbortSignal) {\n  const { createEncoder } = await waitForAbort(import('./enc'), signal);\n  return createEncoder();\n}\n"),
    ]);
    prec_assert_present(&e, "h/use.ts", "use", "g/cjs.js", "cjsFn", Some("unique_global"));
    prec_assert_present(&e, "r/repl.ts", "repl", "r/assign.ts", "assignToObject", None);
    prec_assert_present(&e, "r/repl.ts", "repl", "r/cmds.ts", "defineCommands", None);
    prec_assert_present(&e, "w/rec.ts", "rec", "w/enc.ts", "createEncoder", None);
}

#[test]
fn prec_recursion_never_links_identical_functions_across_files() {
    let rec_ts = "export function errorCodeOf(e: any, depth = 0): string {\n  if (!e) return '';\n  return errorCodeOf(e.cause, depth + 1);\n}\n";
    let rec_py = "def walk_tree(node, depth=0):\n    if not node:\n        return 0\n    return walk_tree(node.child, depth + 1)\n";
    let (_t, e) = prec_index(&[
        ("e/data-access.ts", rec_ts),
        ("f/data-access.ts", rec_ts),
        ("p1/rec.py", rec_py),
        ("p2/rec.py", rec_py),
        ("s/single.ts", "export function onlyRec(n: number): number {\n  return n ? onlyRec(n - 1) : 0;\n}\n"),
        ("k/m.ts", "export function persist() { return 1; }\nexport class Repo {\n  persist() { return persist(); }\n}\n"),
        ("k/m.py", "def persist():\n    return 1\n\n\nclass Repo:\n    def persist(self):\n        return persist()\n"),
    ]);
    prec_assert_absent(&e, "e/data-access.ts", "*", "f/data-access.ts", "*");
    prec_assert_absent(&e, "f/data-access.ts", "*", "e/data-access.ts", "*");
    prec_assert_absent(&e, "p1/rec.py", "*", "p2/rec.py", "*");
    prec_assert_absent(&e, "p2/rec.py", "*", "p1/rec.py", "*");
    // Q1.7: recursive calls are kept as `"recursive"` self-edges (excluded from dead/cycles),
    // and never link to same-named functions in other files.
    prec_assert_present(&e, "s/single.ts", "onlyRec", "s/single.ts", "onlyRec", Some("recursive"));
    // a method calling a same-named module function is NOT recursion
    prec_assert_present(&e, "k/m.ts", "Repo::persist", "k/m.ts", "persist", Some("same_file"));
    prec_assert_present(&e, "k/m.py", "Repo::persist", "k/m.py", "persist", Some("same_file"));
}

#[test]
fn prec_es_module_visibility_gate() {
    let (_t, e) = prec_index(&[
        // non-exported function of an ES module: unreachable from other files by name
        ("lib/hidden.ts", "function hiddenHelper() { return 1; }\nexport const useIt = () => hiddenHelper();\n"),
        ("lib/hidden_imp.ts", "function importedHidden() { return 1; }\nexport const keep = () => importedHidden();\n"),
        ("app/a.ts", "import { keep } from '../lib/hidden_imp';\nexport function a() { keep(); importedHidden(); return hiddenHelper(); }\n"),
        // export forms keep their callers
        ("g/list.ts", "function listed(x: number) { return x; }\nexport { listed };\n"),
        ("g/dflt.ts", "function dflt() { return 1; }\nexport default dflt;\n"),
        ("g/eq.ts", "function eqFn() { return 1; }\nexport = eqFn;\n"),
        ("g/alias.ts", "function renamedFn() { return 1; }\nexport { renamedFn as aliasFn };\n"),
        ("g/impl.ts", "export function barrelFn() { return 1; }\n"),
        ("g/index.ts", "export * from './impl';\nexport { listed as relisted } from './list';\n"),
        // TS script file (no import/export): its declarations are global
        ("g/legacy.ts", "function scriptGlobal() { return 1; }\n"),
        // CommonJS: module.exports leaves exported = 0 and must not be gated
        ("g/cjs.js", "function cjsFn() { return 1; }\nmodule.exports = { cjsFn };\n"),
        ("g/cjs_mixed.js", "import fs from 'fs';\nfunction mixedCjs() { return fs; }\nmodule.exports = { mixedCjs };\n"),
        // .d.ts and declare global are never gated
        ("g/globals.d.ts", "declare function dtsGlobal(): number;\n"),
        ("g/aug.ts", "export {};\ndeclare global {\n  function augGlobal(): number;\n}\n"),
        ("h/use.ts", "import { listed } from '../g/list';\nimport dflt from '../g/dflt';\nimport { barrelFn, relisted } from '../g/index';\nconst { cjsFn } = require('../g/cjs');\n\
export function use() { listed(1); dflt(); barrelFn(); relisted(2); scriptGlobal(); cjsFn(); mixedCjs(); dtsGlobal(); augGlobal(); }\n"),
        ("h/use2.ts", "import eqFn = require('../g/eq');\nexport function use2() { eqFn(); }\n"),
        // gated candidates still count toward ambiguity: the gate removes edges, it never upgrades
        // a surviving low_conf_global to unique_global
        ("k/hid.ts", "function twinName() { return 1; }\nexport const k1 = () => twinName();\n"),
        ("k/pub.ts", "export function twinName() { return 2; }\n"),
        ("k/call.ts", "export function twinCaller() { return twinName(); }\n"),
        // type references by bare name (global_type_ref) get the same gate
        ("t/hidcls.ts", "class HiddenKlass { v = 1; }\nexport const mk = () => new HiddenKlass();\n"),
        ("t/scriptcls.ts", "class ScriptKlass { v = 1; }\n"),
        ("t/typeuse.ts", "export function typeUse(a: HiddenKlass, b: ScriptKlass) { return [a, b]; }\n"),
        // a helper nested in another test file's callback is never a bare-name global
        ("tests/one.test.tsx", "import { it } from 'vitest';\nfunction setup() {\n  function NestedOnly() { return 1; }\n  return NestedOnly();\n}\nit('a', () => { setup(); });\n"),
        ("tests/two.test.tsx", "import { it } from 'vitest';\nit('b', () => { NestedOnly(); });\n"),
    ]);
    assert!(
        prec_find(&e, "tests/two.test.tsx", "*", "tests/one.test.tsx", "NestedOnly").is_empty(),
        "test-nested helper must not be reached by name from another file"
    );
    assert!(
        !prec_find(&e, "tests/one.test.tsx", "setup", "tests/one.test.tsx", "NestedOnly").is_empty(),
        "same-file call to the nested helper must stay"
    );
    prec_assert_absent(&e, "t/typeuse.ts", "typeUse", "t/hidcls.ts", "HiddenKlass");
    prec_assert_present(&e, "t/typeuse.ts", "typeUse", "t/scriptcls.ts", "ScriptKlass", Some("global_type_ref"));
    prec_assert_absent(&e, "k/call.ts", "twinCaller", "k/hid.ts", "twinName");
    prec_assert_present(&e, "k/call.ts", "twinCaller", "k/pub.ts", "twinName", Some("low_conf_global"));
    prec_assert_absent(&e, "app/a.ts", "a", "lib/hidden.ts", "hiddenHelper");
    prec_assert_absent(&e, "app/a.ts", "a", "lib/hidden_imp.ts", "importedHidden");
    prec_assert_present(&e, "app/a.ts", "a", "lib/hidden_imp.ts", "keep", Some("imported_symbol"));
    prec_assert_present(&e, "lib/hidden.ts", "useIt", "lib/hidden.ts", "hiddenHelper", Some("same_file"));
    prec_assert_present(&e, "h/use.ts", "use", "g/list.ts", "listed", Some("imported_symbol"));
    prec_assert_present(&e, "h/use.ts", "use", "g/dflt.ts", "dflt", Some("imported_symbol"));
    prec_assert_present(&e, "h/use.ts", "use", "g/impl.ts", "barrelFn", None);
    prec_assert_present(&e, "h/use.ts", "use", "g/list.ts", "listed", None);
    prec_assert_present(&e, "h/use.ts", "use", "g/legacy.ts", "scriptGlobal", Some("unique_global"));
    prec_assert_present(&e, "h/use.ts", "use", "g/cjs.js", "cjsFn", Some("unique_global"));
    prec_assert_present(&e, "h/use.ts", "use", "g/cjs_mixed.js", "mixedCjs", Some("unique_global"));
    prec_assert_present(&e, "h/use2.ts", "use2", "g/eq.ts", "eqFn", None);

    // `export =`, `export { a }`, `export { a as b }`, `export default a` all mark the declaration exported
    let tmp_dir = _t;
    let store = GraphStore::open(tmp_dir.path()).unwrap();
    let syms = store.all_symbols().unwrap();
    for (path, name) in [("g/eq.ts", "eqFn"), ("g/list.ts", "listed"), ("g/dflt.ts", "dflt"), ("g/alias.ts", "renamedFn")] {
        let s = syms.iter().find(|s| s.file_path == path && s.name == name).unwrap();
        assert!(s.exported, "{}:{} must be exported", path, name);
    }
    let hidden = syms.iter().find(|s| s.name == "hiddenHelper").unwrap();
    assert!(!hidden.exported);
}

#[test]
fn prec_module_script_flip_sync_matches_fresh_index() {
    let tmp = TempDir::new().unwrap();
    write_test_file(&tmp, "g/flip.ts", "function flipGlobal() { return 1; }\n");
    write_test_file(&tmp, "u/user.ts", "export function flipUser() { return flipGlobal(); }\n");
    write_test_file(&tmp, "g/exp.ts", "export function toggled() { return 1; }\n");
    write_test_file(&tmp, "u/user2.ts", "export function toggledUser() { return toggled(); }\n");
    let run_git = |args: &[&str]| {
        let out = std::process::Command::new("git").arg("-C").arg(tmp.path()).args(args).output().unwrap();
        assert!(out.status.success(), "git {:?}: {}", args, String::from_utf8_lossy(&out.stderr));
    };
    run_git(&["init", "-q"]);
    run_git(&["-c", "user.email=t@example.invalid", "-c", "user.name=t", "add", "."]);
    run_git(&["-c", "user.email=t@example.invalid", "-c", "user.name=t", "commit", "-qm", "init"]);
    ripgraph::index_repo(tmp.path(), 0, true).unwrap();
    let e0 = prec_edges(tmp.path());
    prec_assert_present(&e0, "u/user.ts", "flipUser", "g/flip.ts", "flipGlobal", Some("unique_global"));
    prec_assert_present(&e0, "u/user2.ts", "toggledUser", "g/exp.ts", "toggled", Some("unique_global"));

    let fresh_edges = |dir: &std::path::Path| -> Vec<PrecEdge> {
        let copy = TempDir::new().unwrap();
        for rel in ["g/flip.ts", "u/user.ts", "g/exp.ts", "u/user2.ts"] {
            let dst = copy.path().join(rel);
            fs::create_dir_all(dst.parent().unwrap()).unwrap();
            fs::copy(dir.join(rel), dst).unwrap();
        }
        ripgraph::index_repo(copy.path(), 0, true).unwrap();
        prec_edges(copy.path())
    };
    let step = |rel: &str, content: &str| {
        std::thread::sleep(std::time::Duration::from_millis(1100));
        write_test_file(&tmp, rel, content);
        ripgraph::sync_files(tmp.path(), &[]).unwrap();
        let synced = prec_edges(tmp.path());
        assert_eq!(synced, fresh_edges(tmp.path()), "sync after editing {} must equal a fresh index", rel);
        synced
    };
    // script -> module: flipGlobal is no longer visible to u/user.ts
    let e1 = step("g/flip.ts", "function flipGlobal() { return 1; }\nexport {};\n");
    prec_assert_absent(&e1, "u/user.ts", "*", "g/flip.ts", "flipGlobal");
    // module -> script again
    let e2 = step("g/flip.ts", "function flipGlobal() { return 1; }\n");
    prec_assert_present(&e2, "u/user.ts", "flipUser", "g/flip.ts", "flipGlobal", Some("unique_global"));
    // remove / re-add `export` on a function called by name from another file
    let e3 = step("g/exp.ts", "function toggled() { return 1; }\nexport const other = 1;\n");
    prec_assert_absent(&e3, "u/user2.ts", "*", "g/exp.ts", "toggled");
    let e4 = step("g/exp.ts", "export function toggled() { return 1; }\nexport const other = 1;\n");
    prec_assert_present(&e4, "u/user2.ts", "toggledUser", "g/exp.ts", "toggled", Some("unique_global"));
}

/// Step 5: hop-1 callers linked only by name make `coverage` partial, are counted in
/// `name_only_callers`, are marked `match="name"`, and the SQL subgraph path agrees with the full graph.
#[test]
fn prec_name_only_callers_make_coverage_partial() {
    let (tmp, e) = prec_index(&[
        // TS script global: its only callers link by name (unique_global)
        ("g/legacy.ts", "function scriptGlobal() { return 1; }\n"),
        ("h/use.ts", "export function useA() { return scriptGlobal(); }\nexport function useB() { scriptGlobal(); return scriptGlobal(); }\n"),
        // import-backed only
        ("g/list.ts", "export function listed(x: number) { return x; }\n"),
        ("h/use2.ts", "import { listed } from '../g/list';\nexport function use2() { return listed(1); }\n"),
        // mixed: one import-backed caller and one name-only caller of an exported function
        ("g/mixed.ts", "export function mixedFn() { return 1; }\n"),
        ("h/use3.ts", "import { mixedFn } from '../g/mixed';\nexport function viaImport() { return mixedFn(); }\n"),
        ("h/use4.ts", "export function viaName() { return mixedFn(); }\n"),
        // brief fixture: on 0.14.0 `Page`'s useState setter linked to this `setTitle` by name.
        // Step 2 removes that false link, and a non-exported function of an ES module cannot be
        // called from another file, so `Page`'s local call is not a same-name site: coverage is exact.
        ("c/rename.ts", "function setTitle(x: string) { return x; }\nexport const z = () => setTitle('a');\n"),
        ("d/page.tsx", "import { useState } from 'react';\nexport function Page() {\n  const [title, setTitle] = useState('');\n  setTitle('x');\n  return title;\n}\n"),
    ]);
    prec_assert_present(&e, "h/use4.ts", "viaName", "g/mixed.ts", "mixedFn", Some("unique_global"));
    prec_assert_present(&e, "h/use.ts", "useA", "g/legacy.ts", "scriptGlobal", Some("unique_global"));
    let store = GraphStore::open(tmp.path()).unwrap();
    let full = CodeGraph::build(
        store.all_files().unwrap(),
        store.all_symbols().unwrap(),
        store.all_edges().unwrap(),
    )
    .with_raw_calls(store.raw_calls().unwrap());

    let check_parity = |q: &str| -> ripgraph::model::ImpactReport {
        let full_rep = full.compute_impact(q, 2).unwrap();
        for dir in [ImpactDirection::Callers, ImpactDirection::Both] {
            let sub = store.load_impact_subgraph(q, 2, dir).unwrap();
            let sub_rep = sub.compute_impact(q, 2).unwrap();
            assert_eq!(sub_rep.target.id, full_rep.target.id, "{q}");
            assert_eq!(sub_rep.coverage, full_rep.coverage, "coverage parity for {q}");
            assert_eq!(sub_rep.name_only_callers, full_rep.name_only_callers, "name_only parity for {q}");
            let flags = |r: &ripgraph::model::ImpactReport| -> Vec<(String, usize, bool)> {
                let mut v: Vec<_> = r.hop1_callers.iter().map(|c| (c.file_path.clone(), c.line, c.name_only)).collect();
                v.sort();
                v
            };
            assert_eq!(flags(&sub_rep), flags(&full_rep), "per-caller match flags parity for {q}");
        }
        full_rep
    };

    // two distinct callers (useA, useB), three call sites
    let rep = check_parity("g/legacy.ts:scriptGlobal");
    assert_eq!(rep.coverage, "partial");
    assert_eq!(rep.name_only_callers, 2);
    assert!(rep.hop1_callers.iter().all(|c| c.name_only));
    assert!(rep.all_hop1_files.iter().flat_map(|f| f.groups.iter()).all(|g| g.name_only));

    let rep = check_parity("g/list.ts:listed");
    assert_eq!(rep.coverage, "exact");
    assert_eq!(rep.name_only_callers, 0);
    assert!(rep.hop1_callers.iter().all(|c| !c.name_only));

    let rep = check_parity("g/mixed.ts:mixedFn");
    assert_eq!(rep.coverage, "partial");
    assert_eq!(rep.name_only_callers, 1);
    let marked: Vec<(&str, bool)> = rep.hop1_callers.iter().map(|c| (c.file_path.as_str(), c.name_only)).collect();
    assert!(marked.contains(&("h/use3.ts", false)) && marked.contains(&("h/use4.ts", true)), "{marked:?}");

    let rep = check_parity("c/rename.ts:setTitle");
    assert_eq!(rep.coverage, "exact");
    assert_eq!(rep.name_only_callers, 0);
    assert!(rep.unresolved_same_name.is_empty(), "{:?}", rep.unresolved_same_name);
    assert!(rep.hop1_callers.iter().all(|c| c.file_path == "c/rename.ts"));

    let run = |q: &str, fmt: OutputFormat| {
        ripgraph::run_impact(tmp.path(), q, None, 2, 10, 3000, ClassifierBackend::None, fmt, false).unwrap()
    };
    let xml = run("g/legacy.ts:scriptGlobal", OutputFormat::Xml);
    assert!(xml.contains("coverage=\"partial\" name_only_callers=\"2\""), "{xml}");
    assert!(xml.contains("match=\"name\""), "{xml}");
    assert!(xml.contains("[match=name]"), "{xml}");
    let xml = run("g/list.ts:listed", OutputFormat::Xml);
    assert!(xml.contains("coverage=\"exact\" name_only_callers=\"0\""), "{xml}");
    assert!(!xml.contains("match=\"name\"") && !xml.contains("[match=name]"), "{xml}");
    let json: serde_json::Value = serde_json::from_str(&run("g/legacy.ts:scriptGlobal", OutputFormat::Json)).unwrap();
    assert_eq!(json["report"]["coverage"], "partial");
    assert_eq!(json["report"]["name_only_callers"], 2);
    assert_eq!(json["report"]["hop1_callers"][0]["name_only"], true);
    let md = run("g/legacy.ts:scriptGlobal", OutputFormat::Markdown);
    assert!(md.contains("coverage: partial · name_only_callers: 2"), "{md}");
}

#[test]
fn prec_wrapped_default_export_is_exported() {
    let (t, e) = prec_index(&[
        // excalidraw canvases: barrel re-exports a default import of a memo()-wrapped component
        ("c/InteractiveCanvas.tsx", "import React from 'react';\nconst InteractiveCanvas = () => <canvas />;\nconst areEqual = () => true;\nexport default React.memo(InteractiveCanvas, areEqual);\n"),
        ("c/StaticCanvas.tsx", "import { memo, forwardRef } from 'react';\nconst StaticCanvas = () => <canvas />;\nexport default memo(forwardRef(StaticCanvas));\n"),
        ("c/Panel.tsx", "import { observer } from 'mobx-react';\nfunction Panel() { return <div />; }\nexport default observer(Panel);\n"),
        ("c/index.tsx", "import InteractiveCanvas from './InteractiveCanvas';\nimport StaticCanvas from './StaticCanvas';\nexport { InteractiveCanvas, StaticCanvas };\n"),
        ("c/App.tsx", "import { InteractiveCanvas, StaticCanvas } from './index';\nimport Panel from './Panel';\n\
export function App() {\n  return [<InteractiveCanvas />, <StaticCanvas />, <Panel />];\n}\n"),
        // dify workflow-panel.tsx: next/dynamic of a memo()-wrapped default export
        ("d/chat-record.tsx", "import { memo } from 'react';\nconst ChatRecord = () => <div />;\nexport default memo(ChatRecord);\n"),
        ("d/panel.tsx", "import dynamic from 'next/dynamic';\nconst ChatRecord = dynamic(() => import('./chat-record'), { ssr: false });\n\
export function Panel() {\n  return <ChatRecord />;\n}\n"),
        // dify streamdown-wrapper-form.spec.tsx: `{ default: X } = await import()`
        ("d/streamdown-wrapper.tsx", "import { memo } from 'react';\nconst StreamdownWrapper = () => <div />;\nexport default memo(StreamdownWrapper);\n"),
        ("d/form.spec.tsx", "import { it } from 'vitest';\nit('renders', async () => {\n  const { default: StreamdownWrapper } = await import('./streamdown-wrapper');\n  return <StreamdownWrapper />;\n});\n"),
        // a call that is not a component wrapper exports nothing
        ("d/hoc.tsx", "const withTheme = (c: any) => c;\nconst Themed = () => <div />;\nexport default withTheme(Themed);\n"),
    ]);
    let conn = rusqlite::Connection::open(t.path().join(".ripgraph").join("index.db")).unwrap();
    let exported = |path: &str, name: &str| -> bool {
        conn.query_row(
            "SELECT s.exported FROM symbols s JOIN files f ON f.id = s.file_id WHERE f.path = ?1 AND s.qualified_name = ?2",
            rusqlite::params![path, name],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
            != 0
    };
    assert!(exported("c/InteractiveCanvas.tsx", "InteractiveCanvas"), "React.memo(X, eq) exports X");
    assert!(exported("c/StaticCanvas.tsx", "StaticCanvas"), "memo(forwardRef(X)) exports X");
    assert!(exported("c/Panel.tsx", "Panel"), "observer(X) exports X");
    assert!(exported("d/chat-record.tsx", "ChatRecord"));
    assert!(!exported("d/hoc.tsx", "Themed"), "an arbitrary HOC is not a component wrapper");
    prec_assert_present(&e, "c/App.tsx", "App", "c/InteractiveCanvas.tsx", "InteractiveCanvas", None);
    prec_assert_present(&e, "c/App.tsx", "App", "c/StaticCanvas.tsx", "StaticCanvas", None);
    prec_assert_present(&e, "c/App.tsx", "App", "c/Panel.tsx", "Panel", None);
    prec_assert_present(&e, "d/panel.tsx", "Panel", "d/chat-record.tsx", "ChatRecord", None);
    prec_assert_present(&e, "d/form.spec.tsx", "*", "d/streamdown-wrapper.tsx", "StreamdownWrapper", None);
}


#[test]
fn prec_array_element_follows_only_the_declaring_hook_file() {
    let (_t, e) = prec_index(&[
        // excalidraw useTransition.ts: the hook is an alias constant; the closure lives in the polyfill
        ("h/useTransition.ts", "import React, { useCallback } from 'react';\nfunction useTransitionPolyfill() {\n  const startTransition = useCallback((cb: () => void) => cb(), []);\n  return [false, startTransition] as const;\n}\nexport const useTransition = (React as any).useTransition || useTransitionPolyfill;\n"),
        ("h/Section.tsx", "import { useTransition } from './useTransition';\nexport function Section() {\n  const [, startTransition] = useTransition();\n  startTransition(() => {});\n  return null;\n}\n"),
        // dify workflow/index.tsx: setNodes comes from reactflow's useNodesState, not the imported hook file
        ("w/use-collaborative-workflow.ts", "export function useCollaborativeWorkflow() {\n  const setNodes = (n: any) => n;\n  const setEdges = (e: any) => e;\n  return { setNodes, setEdges };\n}\n"),
        ("w/index.tsx", "import { useNodesState } from 'reactflow';\nimport { useCollaborativeWorkflow } from './use-collaborative-workflow';\n\
export function Workflow() {\n  const collaborative = useCollaborativeWorkflow();\n  const [nodes, setNodes] = useNodesState([]);\n  setNodes([]);\n  return <div onClick={() => setNodes(nodes)} data-c={collaborative} />;\n}\n"),
        // no source hook (`Promise.all`, a plain value): behaves like `@local:pattern`
        ("w/pairs.ts", "import { useCollaborativeWorkflow } from './use-collaborative-workflow';\n\
export async function pairs(p: any) {\n  const [setNodes] = await Promise.all([p]);\n  setNodes(1);\n  const [setEdges] = p;\n  setEdges(2);\n  return useCollaborativeWorkflow;\n}\n"),
        // the hook declared in the same file: the element reaches that file's closure
        ("s/counter.ts", "export function useCounter() {\n  const bump = () => 1;\n  return [0, bump] as const;\n}\nexport function Counter() {\n  const [, bump] = useCounter();\n  return bump();\n}\n"),
    ]);
    prec_assert_present(&e, "h/Section.tsx", "Section", "h/useTransition.ts", "useTransitionPolyfill::startTransition", Some("imported_file"));
    prec_assert_absent(&e, "w/index.tsx", "Workflow", "w/use-collaborative-workflow.ts", "useCollaborativeWorkflow::setNodes");
    prec_assert_absent(&e, "w/index.tsx", "*", "w/use-collaborative-workflow.ts", "useCollaborativeWorkflow::setNodes");
    prec_assert_absent(&e, "w/pairs.ts", "pairs", "w/use-collaborative-workflow.ts", "useCollaborativeWorkflow::setNodes");
    prec_assert_absent(&e, "w/pairs.ts", "pairs", "w/use-collaborative-workflow.ts", "useCollaborativeWorkflow::setEdges");
    prec_assert_present(&e, "s/counter.ts", "Counter", "s/counter.ts", "useCounter::bump", Some("same_file"));
}

/// Impact report from the full graph, checked for parity against the impact subgraph loads.
fn prec_impact(root: &std::path::Path, q: &str) -> ripgraph::model::ImpactReport {
    let store = GraphStore::open(root).unwrap();
    let full = CodeGraph::build(
        store.all_files().unwrap(),
        store.all_symbols().unwrap(),
        store.all_edges().unwrap(),
    )
    .with_raw_calls(store.raw_calls().unwrap());
    let full_rep = full.compute_impact(q, 2).unwrap();
    for dir in [ImpactDirection::Callers, ImpactDirection::Both] {
        let sub_rep = store.load_impact_subgraph(q, 2, dir).unwrap().compute_impact(q, 2).unwrap();
        assert_eq!(sub_rep.target.id, full_rep.target.id, "{q}");
        assert_eq!(sub_rep.coverage, full_rep.coverage, "coverage parity for {q}");
        assert_eq!(sub_rep.unresolved_same_name, full_rep.unresolved_same_name, "unresolved parity for {q}");
    }
    full_rep
}

/// The four cases from the external precision bench, verbatim: every target is a non-exported
/// function of an ES module (or a self-recursive exported one), so no call in another file can
/// reach it. Impact must list only the real callers and report `exact`.
#[test]
fn prec_unimportable_targets_report_exact_impact() {
    let (t, e) = prec_index(&[
        ("a/useItems.ts", "async function deleteItem(id: string) { return id; }\nexport function useDeleteItem() {\n  return { mutate: (id: string) => deleteItem(id) };\n}\n"),
        ("b/ItemCard.tsx", "import { useDeleteItem } from '../a/useItems';\nexport function ItemCard() {\n  const { mutate: deleteItem } = useDeleteItem();\n  return deleteItem('1');\n}\n"),
        ("c/rename.ts", "function setTitle(x: string) { return x; }\nexport const z = () => setTitle('a');\n"),
        ("d/page.tsx", "import { useState } from 'react';\nexport function Page() {\n  const [title, setTitle] = useState('');\n  setTitle('x');\n  return title;\n}\n"),
        ("c/ids.ts", "function newId() { return 1; }\nexport const y = () => newId();\n"),
        ("d/Watch.tsx", "export function Watch({ newId }: { newId: () => number }) {\n  return newId();\n}\n"),
        ("a/data-access.ts", "export function errorCodeOf(e: any, depth = 0): string {\n  if (!e) return '';\n  return errorCodeOf(e.cause, depth + 1);\n}\n"),
        ("b/data-access.ts", "export function errorCodeOf(e: any, depth = 0): string {\n  if (!e) return '';\n  return errorCodeOf(e.cause, depth + 1);\n}\n"),
        // control: a script file (no import/export) is a real global, so a name-only call stays partial
        ("g/legacy.ts", "function scriptGlobal() { return 1; }\n"),
        ("h/use.ts", "export function useA() { return scriptGlobal(); }\n"),
    ]);
    prec_assert_absent(&e, "b/ItemCard.tsx", "*", "a/useItems.ts", "deleteItem");
    prec_assert_absent(&e, "d/page.tsx", "*", "c/rename.ts", "*");
    prec_assert_absent(&e, "d/Watch.tsx", "*", "c/ids.ts", "*");
    prec_assert_absent(&e, "a/data-access.ts", "*", "b/data-access.ts", "*");
    prec_assert_absent(&e, "b/data-access.ts", "*", "a/data-access.ts", "*");
    for (q, own) in [
        ("a/useItems.ts:deleteItem", "a/useItems.ts"),
        ("c/rename.ts:setTitle", "c/rename.ts"),
        ("c/ids.ts:newId", "c/ids.ts"),
        ("a/data-access.ts:errorCodeOf", "a/data-access.ts"),
        ("b/data-access.ts:errorCodeOf", "b/data-access.ts"),
    ] {
        let rep = prec_impact(t.path(), q);
        assert_eq!(rep.coverage, "exact", "{q}: {:?}", rep.unresolved_same_name);
        assert!(rep.unresolved_same_name.is_empty(), "{q}: {:?}", rep.unresolved_same_name);
        assert_eq!(rep.name_only_callers, 0, "{q}");
        assert!(rep.hop1_callers.iter().all(|c| c.file_path == own), "{q}");
    }
    let rep = prec_impact(t.path(), "g/legacy.ts:scriptGlobal");
    assert_eq!(rep.coverage, "partial");
    assert!(rep.hop1_callers.iter().any(|c| c.file_path == "h/use.ts"));
}

/// Destructuring from a test-runner module loader is a module load, not a local binding:
/// the names keep resolving to the loaded module's exports.
#[test]
fn prec_test_runner_module_loaders_keep_import_tiers() {
    let (_t, e) = prec_index(&[
        ("svc/es.ts", "export function streamEvents(a: any) { return a }\nexport const helper = 1\n"),
        // tree-sitter-typescript misparses the generic call as a comparison chain
        ("t/a.spec.ts", "import { vi } from 'vitest'\nasync function runA() {\n  const { streamEvents } =\n    await vi.importActual<typeof import('../svc/es')>('../svc/es')\n  streamEvents(1)\n}\n"),
        ("t/b.spec.tsx", "import { vi } from 'vitest'\nasync function runB() {\n  const { streamEvents } =\n    await vi.importActual<typeof import('../svc/es')>('../svc/es')\n  streamEvents(1)\n}\n"),
        ("t/c.test.js", "function runC() {\n  const { streamEvents } = jest.requireActual('../svc/es')\n  streamEvents(1)\n}\n"),
        ("t/d.spec.ts", "import { vi } from 'vitest'\nvi.mock('../svc/es', async (importOriginal) => {\n  const { streamEvents } = (await importOriginal()) as any\n  return { streamEvents: () => streamEvents(1) }\n})\n"),
        // a local helper that returns `import()`
        ("t/e.spec.ts", "const loadEs = async () => {\n  return import('../svc/es')\n}\nasync function runE() {\n  const { streamEvents } = await loadEs()\n  streamEvents(1)\n}\n"),
        ("t/f.spec.ts", "function loadEs() { return import('../svc/es') }\nasync function runF() {\n  const { streamEvents } = await loadEs()\n  streamEvents(1)\n}\n"),
        // control: an ordinary local factory stays a local binding
        ("t/g.spec.ts", "function makeLocal() { return { streamEvents: (x: number) => x } }\nfunction runG() {\n  const { streamEvents } = makeLocal()\n  streamEvents(1)\n}\n"),
    ]);
    for f in ["t/a.spec.ts", "t/b.spec.tsx", "t/c.test.js", "t/d.spec.ts", "t/e.spec.ts", "t/f.spec.ts"] {
        prec_assert_present(&e, f, "*", "svc/es.ts", "streamEvents", None);
    }
    prec_assert_absent(&e, "t/g.spec.ts", "*", "svc/es.ts", "*");
}

/// `const { Wrapper } = createWrapper()` where `createWrapper` is a same-file factory that declares
/// `Wrapper` inside its body links to that declaration, not to same-named symbols elsewhere.
#[test]
fn prec_same_file_factory_destructuring_links_inner_declaration() {
    let src = "import { x } from '../lib'\nconst createWrapper = (searchParams = '') => {\n  const q = 1\n  const Wrapper = ({ children }: { children: any }) => (<div>{children}</div>)\n  return { Wrapper, q }\n}\nconst makeB = () => {\n  function Inner() { return 1 }\n  return { Inner }\n}\ndescribe('t', () => {\n  it('a', () => {\n    const { Wrapper } = createWrapper('?')\n    const { Inner } = makeB()\n    render(<Wrapper />)\n    Inner()\n  })\n})\n";
    let (_t, e) = prec_index(&[
        ("src/lib.ts", "export const x = 1\n"),
        ("src/__tests__/a.spec.tsx", src),
        ("src/b.tsx", src),
        // decoys with the same names
        ("src/other.tsx", "export function Inner() { return 2 }\nexport const Wrapper = ({ children }: { children: any }) => (<span>{children}</span>)\n"),
    ]);
    for f in ["src/__tests__/a.spec.tsx", "src/b.tsx"] {
        prec_assert_absent(&e, f, "*", "src/other.tsx", "*");
        let is = |q: &str, n: &str| q == n || q.ends_with(&format!("::{n}"));
        let inner: Vec<_> = e.iter().filter(|x| x.0 == f && x.2 == f && is(&x.3, "Inner") && x.1 != "makeB").collect();
        let wrapper: Vec<_> = e.iter().filter(|x| x.0 == f && x.2 == f && is(&x.3, "Wrapper") && x.1 != "createWrapper").collect();
        assert!(!inner.is_empty(), "{f}: Inner() must link to the factory's Inner: {e:#?}");
        assert!(!wrapper.is_empty(), "{f}: <Wrapper /> must link to the factory's Wrapper: {e:#?}");
    }
}

/// A factory-local function in an imported test fixture is `@nested`: it must not capture
/// `result.current.submit()` from the real hook's `submit`.
#[test]
fn prec_test_fixture_factory_local_does_not_capture_methods() {
    let (_t, e) = prec_index(&[
        ("src/use-session.ts", "export function useSession() {
  const submit = (v: string) => v
  return { submit }
}
"),
        ("src/__tests__/fixtures/transport.ts", "export const createTransport = () => {
  const submit = (v: string) => v
  return { submit }
}
"),
        ("src/__tests__/session.spec.ts", "import { useSession } from '../use-session'
import { createTransport } from './fixtures/transport'
it('a', () => {
  const t = createTransport()
  const result = { current: useSession() }
  result.current.submit('x')
})
"),
    ]);
    prec_assert_absent(&e, "src/__tests__/session.spec.ts", "*", "src/__tests__/fixtures/transport.ts", "createTransport::submit");
    prec_assert_absent(&e, "src/__tests__/session.spec.ts", "*", "src/__tests__/fixtures/transport.ts", "submit");
}

/// `import Welcome from './comp/Welcome'; export { Welcome }` is a barrel re-export of a default export.
#[test]
fn prec_barrel_reexport_of_default_import() {
    let (_t, e) = prec_index(&[
        ("pkg/comp/Welcome.tsx", "import { memo } from 'react'\nconst Welcome = () => <div />\nWelcome.displayName = 'Welcome'\nexport default memo(Welcome)\n"),
        ("pkg/index.tsx", "import Welcome from './comp/Welcome'\nexport { Welcome }\n"),
        ("app/use.tsx", "import { Welcome } from '../pkg'\nexport function App() { return <Welcome /> }\n"),
    ]);
    prec_assert_present(&e, "app/use.tsx", "App", "pkg/comp/Welcome.tsx", "*", None);
}

/// A workspace package whose `exports` / `main` point at build output (`./dist/index.js`)
/// resolves to the package's `src/` sources.
#[test]
fn prec_workspace_package_dist_entry_maps_to_src() {
    let (_t, e) = prec_index(&[
        ("packages/core/package.json", "{\n  \"name\": \"@acme/core\",\n  \"main\": \"./dist/index.js\",\n  \"exports\": {\n    \".\": { \"types\": \"./dist/index.d.ts\", \"import\": \"./dist/index.mjs\" },\n    \"./util\": \"./dist/util.js\"\n  }\n}\n"),
        ("packages/core/src/index.ts", "export function coreFn() { return 1 }\n"),
        ("packages/core/src/util.ts", "export function utilFn() { return 2 }\n"),
        ("packages/legacy/package.json", "{ \"name\": \"@acme/legacy\", \"main\": \"build/main.js\" }\n"),
        ("packages/legacy/src/main.ts", "export function legacyFn() { return 3 }\n"),
        ("packages/app/package.json", "{ \"name\": \"@acme/app\", \"dependencies\": { \"@acme/core\": \"*\", \"@acme/legacy\": \"*\" } }\n"),
        ("packages/app/src/run.ts", "import { coreFn } from '@acme/core'\nimport { utilFn } from '@acme/core/util'\nimport { legacyFn } from '@acme/legacy'\nexport function run() { return coreFn() + utilFn() + legacyFn() }\n"),
    ]);
    prec_assert_present(&e, "packages/app/src/run.ts", "run", "packages/core/src/index.ts", "coreFn", Some("imported_symbol"));
    prec_assert_present(&e, "packages/app/src/run.ts", "run", "packages/core/src/util.ts", "utilFn", Some("imported_symbol"));
    prec_assert_present(&e, "packages/app/src/run.ts", "run", "packages/legacy/src/main.ts", "legacyFn", Some("imported_symbol"));
}

/// `(cond ? a : b)(x)` references both branches.
#[test]
fn prec_ternary_callee_references_both_branches() {
    let (_t, e) = prec_index(&[
        ("m.ts", "export function createA(x: number) { return x }\nexport function createB(x: number) { return x }\n"),
        ("use.ts", "import { createA, createB } from './m'\nexport function pick(c: boolean) { return (c ? createA : createB)(1) }\nexport function pick2(c: boolean) { return (c && createA || createB)(1) }\n"),
    ]);
    prec_assert_present(&e, "use.ts", "pick", "m.ts", "createA", None);
    prec_assert_present(&e, "use.ts", "pick", "m.ts", "createB", None);
    prec_assert_present(&e, "use.ts", "pick2", "m.ts", "createA", None);
    prec_assert_present(&e, "use.ts", "pick2", "m.ts", "createB", None);
}

/// A receiver whose class comes from an external module (`node:worker_threads`) must not link
/// its methods to same-named repo methods.
#[test]
fn prec_external_receiver_type_does_not_link_repo_methods() {
    let (_t, e) = prec_index(&[
        ("src/emitter.ts", "export class Emitter {\n  on(ev: string, cb: () => void) { return this }\n  terminate() { return 1 }\n}\n"),
        ("src/pool.ts", "import { Worker } from 'node:worker_threads'\nexport function spawn() {\n  const w = new Worker('./w.js')\n  w.on('message', () => {})\n  return w.terminate()\n}\n"),
        // control: a repo-typed receiver still links
        ("src/own.ts", "import { Emitter } from './emitter'\nexport function own() {\n  const m = new Emitter()\n  m.on('x', () => {})\n}\n"),
    ]);
    prec_assert_absent(&e, "src/pool.ts", "*", "src/emitter.ts", "*");
    prec_assert_present(&e, "src/own.ts", "own", "src/emitter.ts", "Emitter::on", None);
}

/// `importOriginal<typeof import('x')>()` used to break tree-sitter's parse of the rest of the file,
/// dropping every later declaration. The type argument is now blanked before parsing.
#[test]
fn prec_typeof_import_type_argument_keeps_rest_of_file_parsed() {
    let spec = "import { vi } from 'vitest'\nvi.mock('../svc/env', async (importOriginal) => {\n  const actual = await importOriginal<typeof import('../svc/env')>()\n  return { ...actual }\n})\nvi.mock('../svc/es', async () => {\n  const { streamEvents } = await vi.importActual<typeof import('../svc/es')>('../svc/es')\n  return { streamEvents }\n})\nconst createWrapper = (q = '') => {\n  const Wrapper = ({ children }: { children: any }) => (<div>{children}</div>)\n  return { Wrapper, q }\n}\nfunction laterHelper() { return 'ok' }\ndescribe('t', () => {\n  it('a', () => {\n    const { Wrapper } = createWrapper('?')\n    render(<Wrapper />)\n    laterHelper()\n  })\n})\n";
    let (t, e) = prec_index(&[
        ("svc/env.ts", "export const env = 1\n"),
        ("svc/es.ts", "export function streamEvents(a: any) { return a }\n"),
        ("t/state.spec.tsx", spec),
    ]);
    let store = GraphStore::open(t.path()).unwrap();
    let names: Vec<(String, String, usize)> = store
        .all_symbols()
        .unwrap()
        .into_iter()
        .filter(|s| s.file_path == "t/state.spec.tsx")
        .map(|s| (s.name.clone(), s.qualified_name.clone(), s.start_line))
        .collect();
    assert!(names.iter().any(|n| n.0 == "createWrapper" && n.2 == 10), "{names:?}");
    assert!(names.iter().any(|n| n.0 == "laterHelper" && n.2 == 14), "{names:?}");
    assert!(names.iter().any(|n| n.1 == "createWrapper::Wrapper" && n.2 == 11), "{names:?}");
    prec_assert_present(&e, "t/state.spec.tsx", "*", "t/state.spec.tsx", "laterHelper", Some("same_file"));
    prec_assert_present(&e, "t/state.spec.tsx", "createWrapper", "t/state.spec.tsx", "createWrapper::Wrapper", Some("local_fn_ref"));
    let wrapper: Vec<_> = e
        .iter()
        .filter(|x| x.0 == "t/state.spec.tsx" && x.2 == "t/state.spec.tsx" && x.3 == "createWrapper::Wrapper" && x.1 != "createWrapper")
        .collect();
    assert!(!wrapper.is_empty(), "{e:#?}");
}

/// pytest layout: `svc/tests/test_main.py` does `import main` (the directory holding `tests/` is on
/// `sys.path`), so `main.handler()` is a call of `svc/main.py:handler`.
#[test]
fn prec_python_test_imports_module_under_test_by_bare_name() {
    let (t, e) = prec_index(&[
        ("svc/main.py", "def handler(event):\n    return event\n"),
        ("svc/tests/test_main.py", "import main\n\ndef test_handler():\n    assert main.handler(1) == 1\n"),
        // control: a stdlib name never resolves to a local file this way
        ("svc/logging.py", "def info(x):\n    return x\n"),
        ("svc/tests/test_log.py", "import logging\n\ndef test_log():\n    logging.info('x')\n"),
    ]);
    prec_assert_present(&e, "svc/tests/test_main.py", "test_handler", "svc/main.py", "handler", None);
    prec_assert_absent(&e, "svc/tests/test_log.py", "*", "svc/logging.py", "*");
    let rep = prec_impact(t.path(), "svc/main.py:handler");
    assert_eq!(rep.coverage, "exact", "{:?}", rep.unresolved_same_name);
    assert!(rep.hop1_callers.iter().any(|c| c.file_path == "svc/tests/test_main.py"));
}

/// `const env = server.environments.ssr` (with `server: DevServer`) is a property value of unknown
/// type: `env.transformRequest()` must not guess `DevServer::transformRequest` from imported files.
#[test]
fn prec_member_value_local_does_not_guess_imported_methods() {
    let (_t, e) = prec_index(&[
        ("src/server.ts", "export interface DevServer {\n  environments: Record<string, any>\n  transformRequest(url: string): void\n  listen(): void\n}\n"),
        ("src/env.ts", "export class DevEnvironment {\n  transformRequest(url: string) { return url }\n}\n"),
        ("t/a.spec.ts", "import type { DevServer } from '../src/server'\nlet server: DevServer\nfunction setup() {\n  const env = server.environments.ssr\n  env.transformRequest('x')\n  server.listen()\n}\n"),
    ]);
    prec_assert_absent(&e, "t/a.spec.ts", "*", "src/server.ts", "DevServer::transformRequest");
    prec_assert_present(&e, "t/a.spec.ts", "setup", "src/server.ts", "DevServer::listen", None);
}

/// A property-value local is still typed by field inference: `const c = runner.hmrClient` where a
/// class declares `hmrClient: HMRClient` links `c.notify()` to `HMRClient::notify`.
#[test]
fn prec_member_value_local_keeps_field_type_inference() {
    let (_t, e) = prec_index(&[
        ("src/client.ts", "export class HMRClient {\n  notify(x: string) { return x }\n}\n"),
        ("src/runner.ts", "import { HMRClient } from './client'\nexport class Runner {\n  hmrClient: HMRClient = new HMRClient()\n}\n"),
        ("src/handler.ts", "import type { Runner } from './runner'\nexport function handle(runner: Runner) {\n  const hmrClient = runner.hmrClient\n  hmrClient.notify('x')\n}\n"),
    ]);
    prec_assert_present(&e, "src/handler.ts", "handle", "src/client.ts", "HMRClient::notify", None);
}

/// A property-value local whose guessed method belongs to another class keeps the guess:
/// `const environment = ctx.environment; environment.getTopLevelConfig()` (vite `asset.ts`).
#[test]
fn prec_member_value_local_keeps_guess_of_other_class() {
    let (_t, e) = prec_index(&[
        ("src/env.ts", "export class PartialEnvironment {\n  getTopLevelConfig() { return 1 }\n}\n"),
        ("src/ctx.ts", "import { PartialEnvironment } from './env'\nexport interface PluginContext {\n  environment: any\n}\nexport type E = PartialEnvironment\n"),
        ("src/asset.ts", "import type { PluginContext } from './ctx'\nimport { PartialEnvironment } from './env'\nexport function toUrl(pluginContext: PluginContext) {\n  const environment = pluginContext.environment\n  return environment.getTopLevelConfig()\n}\n"),
    ]);
    prec_assert_present(&e, "src/asset.ts", "toUrl", "src/env.ts", "PartialEnvironment::getTopLevelConfig", None);
}
