use ripgraph::graph::{apply_impact_caps, CodeGraph};
use ripgraph::model::EdgeKind;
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
        imp.contains("RouterContext::it(\"calls intercept cleanly\")"),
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
