# ripgraph

[![Release](https://img.shields.io/github/v/release/Tikkaaa3/ripgraph?style=flat&color=blue)](https://github.com/Tikkaaa3/ripgraph/releases/latest)
[![Crates.io](https://img.shields.io/crates/v/ripgraph?style=flat&color=orange)](https://crates.io/crates/ripgraph)
[![License: MIT](https://img.shields.io/badge/license-MIT-green)](LICENSE)
[![Languages](https://img.shields.io/badge/languages-16-blue)](#supported-languages)
[![Zero Daemon](https://img.shields.io/badge/runtime-standalone_%2F_zero_daemon-lightgrey)](#design-principles)

**A fast, local-first AST code graph and token-budgeted context packer for AI coding agents and developers.**

`ripgraph` parses your repository with Tree-sitter, resolves imports, calls, inheritance, tests, and git co-change into a single SQLite WAL + FTS5 database, and packs fresh, line-numbered code slices under a hard `--budget` token limit.

It is **100% standalone and zero-daemon by default**. If you want local semantic intelligence, a one-command optional **Laya** helper unlocks breaking-change risk triage, zero-identifier intent search, dynamic-call disambiguation, and cached architectural role labeling — entirely on your own machine.

---

## Quick Start

### 1. Install

**Homebrew (macOS / Linux):**
```bash
brew install Tikkaaa3/tap/ripgraph
```

**Shell installer (macOS / Linux, no toolchain required):**
```bash
curl -fsSL https://raw.githubusercontent.com/Tikkaaa3/ripgraph/main/install.sh | sh
```

**Windows (PowerShell, no toolchain required):**
```powershell
irm https://raw.githubusercontent.com/Tikkaaa3/ripgraph/main/install.ps1 | iex
```

**Cargo (crates.io):**
```bash
cargo install ripgraph
```

### 2. Wire up your repo & AI coding agents in one command

```bash
cd your-project

# Indexes the repo, adds .ripgraph/ to .git/info/exclude (keeps git status clean),
# writes concise instructions for your AI agents, and installs silent auto-sync hooks
ripgraph install --agent claude,codex --hooks
# Preview changes without writing files, or remove agent instructions & hooks cleanly:
ripgraph install --agent claude --hooks --dry-run
ripgraph uninstall --agent claude

# Verify everything is healthy
ripgraph doctor
```

Supported `--agent` targets: `claude` (`CLAUDE.md` + local gitignored `.claude/settings.local.json` `PostToolUse` hook by default; pass `--shared-hooks` for committed `.claude/settings.json`), `codex` (`AGENTS.md`), `cursor` (`.cursor/rules/ripgraph.mdc`), `windsurf` (`.windsurfrules`), `gemini` (`GEMINI.md`), `cline` (`.clinerules`), `opencode` (`OPENCODE.md`), `zed` (`.rules`), `aider` (`CONVENTIONS.md`), or `all`.

---

## What It Actually Outputs

Instead of dumping raw grep lines or bloated file reads into an LLM's context window, `ripgraph` returns structured, line-numbered XML (or `--format md|json`) strictly capped to `--budget` tokens:

```bash
ripgraph impact Handle::current \
  --task "return Result<Handle, TryCurrentError> instead of panicking when outside runtime" \
  --budget 3000
```

```xml
<impact_pack target="tokio/src/runtime/handle.rs:Handle::current"
             coverage="exact" classifier="laya(risk-triage)"
             prod_hop1="12" hop1_truncated="2" hop2="16" hop3="16" deeper="15"
             budget="3000" used_tokens="2949">

<target path="tokio/src/runtime/handle.rs" symbol="Handle::current" lines="144-148">
144:     pub fn current() -> Self {
145:         Handle {
146:             inner: scheduler::Handle::current(),
147:         }
148:     }
</target>

<all_caller_files total_files="20" prod_files="10" test_files="10" total_sites="54" coverage="exact">
  tokio-util/src/io/sync_bridge.rs
    SyncIoBridge::new (L393-395): L394
  tokio/src/runtime/blocking/pool.rs
    spawn_blocking (L238-245): L243
    spawn_mandatory_blocking (L257-264): L262
  tokio/src/task/builder.rs
    Builder::spawn_blocking (L186-196): L194
  ...
</all_caller_files>

<risk_triage classifier="laya(risk-triage)" high="3" medium="5" safe="0">
  [HIGH 0.82] tokio/src/task/builder.rs:Builder::spawn_blocking (L194) — direct call in public API
  [HIGH 0.78] tokio/src/io/bsd/poll_aio.rs:Aio::new_with_interest (L143) — direct breaking dependency
  [HIGH 0.78] tokio/src/runtime/blocking/pool.rs:spawn_mandatory_blocking (L262) — direct breaking dependency
  [MEDIUM 0.72] tokio/src/runtime/blocking/pool.rs:spawn_blocking (L243) — review callsite behavior
  ...
</risk_triage>

<hop1_callers prod_total="12" snippets_shown="10" omitted_prod_snippets="2">
  ...
</hop1_callers>
</impact_pack>
```

Note the `coverage` attribute: `ripgraph` is explicit about static certainty (`exact`, `semantic-verified`, or `partial` with `<unresolved_same_name>` listing any dynamically-typed callsites it could not prove statically).

---

## Core Commands

```bash
# Search by concept, topic, or symbol (FTS5 BM25 + PageRank + optional Laya intent search)
ripgraph query "how does connection pooling handle timeouts" --budget 2500

# Blast-radius impact analysis: callers (default), forward callees, batch JSONL, or exact file:line targeting
ripgraph impact AuthService::save --task "add tenant_id parameter" --depth 3 --budget 3500
ripgraph impact src/models.py:607      # targets the enclosing symbol (e.g. a @property setter vs getter)
ripgraph impact ASGIHandler::handle --direction callees --depth 3
printf "src/a.ts:foo\nsrc/b.py:bar\n" | ripgraph --timings impact --stdin --format json --budget-per-symbol

# Batch-read exact symbols, multi-target shorthand (`file:Sym1,Sym2`), line ranges, or file outlines
ripgraph slice src/orders.rs:create_order,cancel_order src/types.rs:10-45 --budget 3000
ripgraph slice --outline src/handlers/base.py src/handlers/asgi.py

# AST blast radius of your current git diff & change-aware test selection
ripgraph diff
ripgraph diff --base main
ripgraph diff --tests --format plain   # pipe directly into cargo test / pytest / vitest / go test

# Shortest directed call / inheritance paths between two symbols (multi-candidate across workspaces)
ripgraph path handle_http_post save_row --max-hops 6

# Architecture, Louvain communities, God Nodes, cycles, dead code & structural finder
ripgraph arch --clusters --semantic
ripgraph cycles --level file
ripgraph dead --limit 0                # separates truly unused vs test-only internal symbols (default --limit 80)
ripgraph find --kind struct --in crates/core --min-callers 2
ripgraph report --out GRAPH_REPORT.md  # deterministic zero-LLM markdown repo report
ripgraph map --focus src/auth --semantic

# On-demand 3-pane, 4-view offline local UI explorer (zero daemon; Ctrl+C to stop) or static HTML export
ripgraph ui
ripgraph ui --export graph.html

# Index maintenance & diagnostics
ripgraph index --threads 4             # full or incremental index (BLAKE3 content-hashed; --threads optional)
ripgraph sync src/auth/service.ts      # scoped incremental sync
ripgraph hooks install                 # silent post-commit / post-merge / post-checkout sync
ripgraph watch                         # optional foreground file watcher
ripgraph doctor                        # health, freshness, git hygiene, hooks, agents & Laya check
ripgraph stats                         # language & edge breakdown
```

---

## Optional Local Semantic Turbocharger (Laya)

`ripgraph` never requires an LLM, API key, or daemon to work. When you want deeper semantic capabilities locally (zero cloud tokens), you can enable **Laya** (`ggml-org/Laya-GGUF`, ~429 MB Q8_0 on CPU or GPU) in two commands:

```bash
ripgraph laya install   # downloads official Laya-Q8_0.gguf + llama-server (or override with --model / --llama-server)
ripgraph laya start     # launches detached on 127.0.0.1:8081 and waits for /health
ripgraph laya status    # endpoint, latency, PID, configured paths
ripgraph laya logs      # recent server logs
ripgraph laya stop
```

When Laya is running, `ripgraph` auto-detects it and unlocks 4 capabilities while keeping exact symbol lookups on the `<25 ms` structural fast path:

1. **Semantic Risk Triage (`ripgraph impact <sym> --task "<change>"`)** — inspects 5-line code windows around real Hop-1 production call sites and classifies each into `[HIGH]`, `[MEDIUM]`, or `[SAFE]` with calibrated scores, moving high-risk callers to the top.
2. **Zero-Identifier Intent Search (`ripgraph query`)** — engages on pure natural-language conceptual queries with scattered lexical hits while leaving exact/identifier queries untouched.
3. **Dynamic-Call Disambiguation (`<unresolved_same_name>`)** — annotates untyped same-name callsites as `[likely]` or `[unlikely]` without hiding any site, upgrading `coverage` to `"semantic-verified"` when all remaining untyped sites are confirmed noise.
4. **SQLite-Cached Architectural Role Labeling (`ripgraph map --semantic`, `ripgraph arch --semantic`)** — classifies top files into `entrypoint`, `routing`, `auth`, `storage`, `worker`, `config`, `errors`, or `core` and caches results in SQLite keyed by `(file_path, file_hash)` so repeat runs hit cache with zero model calls.

Pass `--classifier none` on any command to force pure structural mode.

---

## On-Demand Offline UI (`ripgraph ui`)

For human exploration and PR reviews, `ripgraph ui` launches a lightweight 3-pane IDE-style local web explorer using Rust's standard `TcpListener` (no background daemon, no external CDN dependencies, exits cleanly on `Ctrl+C`):

- **Architecture Map** — layered Louvain communities and directory modules with curved coupling arrows, circular-dependency red flags, God Nodes strip, and double-click drill-down.
- **Focus-Mode Dependency Graph** — cluster-gravity 2D canvas with `All` / `Cluster` / `1-Hop` / `2-Hop` focus modes, cursor-zoom, draggable nodes, hover dimming, edge-kind filters, and a `Show Tests` toggle.
- **Visual Blast Radius & Call Path Swimlane DAG** — renders `impact` (`Hop 3 → Hop 2 → Hop 1 [Laya Risk colors] → Target → Callees`) and shortest call paths interactively; clicking any node opens its highlighted call-site line in the resizable split Code Drawer.
- **Git Diff Review & Code Health** — live `diff` blast radius with 1-click **Copy Impacted Tests**, plus `dead` (unreferenced vs. test-only) and `cycles` (file/module) panels.
- **Power-User Ergonomics** — global `Cmd/Ctrl+K` Command Palette, offline syntax-highlighted Code Slicer, 1-click Copy CLI / VS Code deep-links, and Light/Dark theme toggle.

Need to share a snapshot in a PR or open it completely offline? Run `ripgraph ui --export graph.html` to write a privacy-safe single self-contained HTML file (no local filesystem paths embedded).

---

## Benchmarks (Honest Numbers)

I evaluated `ripgraph` (`v0.8.8`, before the `v0.9.0` Laya upgrade) across **12 public repositories in 4 languages** (`tokio`, `axum`, `ripgrep`, `caddy`, `prometheus`, `cli/cli`, `django`, `fastapi`, `pytest`, `nestjs`, `vite`, `trpc`), with **4 real-world engineering tasks per repo × 3 repeated trials = 576 Claude Haiku runs** comparing:

- **Baseline** — standard Claude Code tools (`Grep`, `Glob`, `Read`)
- **Graphify** — pre-indexed Graphify knowledge graph
- **codebase-memory-mcp (CBM)** — pre-indexed CBM MCP server
- **ripgraph** — pre-indexed `ripgraph` CLI

### Grand Total (`N = 144` runs per tool, `mean ± std`)

| Tool | Accuracy | Turns | Wall Time | Input Tokens | Raw Cost | Cache-Norm Cost | Primary Tool Calls / Run |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| **Baseline** | 99.0 ± 4.3% | 25.5 ± 10.1 | 72.6 ± 24.9s | 567.6K ± 272.8K | `$0.0273` | `$0.1079` | 0.0 |
| **Graphify** | 99.5 ± 2.5% | 24.1 ± 8.7 | 79.2 ± 26.7s | 585.3K ± 252.9K | `$0.0237` | `$0.1111` | 2.3 |
| **CBM (MCP)** | 99.3 ± 3.6% | 24.5 ± 9.4 | 65.9 ± 21.5s | 550.1K ± 292.8K | `$0.0236` | `$0.1009` | 1.1 |
| **ripgraph** | **98.9 ± 7.9%\*** | **11.2 ± 5.6** | **54.0 ± 25.4s\*\*** | **377.1K ± 203.3K** | **`$0.0166`** | **`$0.0748`** | **6.2** |

**Honest notes on those numbers:**
- **\*Accuracy footnote:** `ripgraph` scored `140/144` perfect `8/8` runs (the highest perfect-run rate of all 4 tools). One single run (`cli/cli`) scored `1/8` due to a Claude Code runner quirk where a backgrounded `rg` timed out at 120s and overwrote the completed `8/8` final message with a 2-sentence status note. Excluding that runner overwrite, `ripgraph` accuracy was **99.5 ± 3.3%**.
- **\*\*Wall time footnote:** One `fastapi` run experienced a `283s` Anthropic API retry stall (tool time was `3.9s`); excluding that API stall, `ripgraph` wall time was **52.7 ± 16.2s** (lowest variance across all 4 tools).
- **Why CLI adoption mattered:** Agents called `ripgraph` in **99.3%** of runs (`143/144`, `6.2` calls/run), cutting turns by **~55%** (`11.2` vs `24.1–25.5`) and cache-normalized token cost by **~31%** vs baseline (`$0.0748` vs `$0.1079`). By contrast, Claude Haiku skipped CBM's MCP tools in `101/144` runs (`70.1%` zero-tool rate) and fell back to `Grep`/`Read`.
- **Public zero-cost SWE-bench Verified eval & 4-tier test suite:** In addition to the 576-run agentic study above, I maintain a reproducible 4-tier benchmark stack (`56/56` deterministic CI + precision/recall/fuzz tests, a zero-cost SWE-bench Verified / LocBench retrieval harness in [`benchmarks/public_eval/`](benchmarks/public_eval/README.md) where `ripgraph` standalone beats full-repo lexical BM25 across 80 stratified issues on **File Recall@1 (`48.3%` vs `47.0%`)**, **File Recall@5 (`80.0%` vs `74.9%`)**, **File Hit@5 (`86.2%` vs `81.2%`)**, **File MRR@5 (`67.7%` vs `63.5%`)**, and **Function Recall@5 (`44.0%`)** at **-48.9% fewer tokens** (`2,385` vs `4,668`) and `76.6 ms` p50 cold CLI latency, and an engine speed benchmark in [`benchmarks/speed_bench.py`](benchmarks/speed_bench.py)). See [BENCHMARKING.md](BENCHMARKING.md) for full methodology and numbers.

---

## Where `ripgraph` Fits — And Where Other Tools Are Better

Every tool makes real trade-offs. Here is an honest breakdown:

- **Choose `ripgraph`** if you work in a terminal/IDE coding agent (Claude Code, Codex, Cursor, Windsurf, `pi`) and want a **single zero-daemon binary**, fast incremental Tree-sitter indexing, exact blast-radius & git-diff impact analysis, hard token budgets, and optional local semantic triage with Laya.
- **Choose [Graphify](https://github.com/safishamsi/graphify)** if you want a **multimodal knowledge graph** spanning code, PDFs, papers, screenshots, and whiteboard photos, with Obsidian vault and wiki generation.
- **Choose [codebase-memory-mcp](https://github.com/DeusData/codebase-memory-mcp)** if your agent runs in a **strict MCP-only sandbox** without shell access (`ripgraph` intentionally does not ship an MCP server today), or if you need cross-repo graphs, Hybrid LSP type checking, or coverage across 100+ niche languages.

---

## Supported Languages

16 languages parsed natively (12 via Tree-sitter + 4 zero-dependency structural parsers; zero external LSP required):

| Language | Extensions | Highlights |
| :--- | :--- | :--- |
| **Rust** | `.rs` | `impl` methods, `pub` vs `pub(crate)`, struct/enum/type & GPUI `actions!` references, Cargo workspaces & `tests/`, `cfg_*!` / `pin_project!` re-parsing, `#[cfg(test)]` isolation |
| **TypeScript / TSX** | `.ts`, `.mts`, `.cts`, `.tsx` | Nested `tsconfig.json`/`jsconfig.json` aliases + `"extends"` + JSONC trailing commas, monorepo workspaces, barrels, nested local functions & returned/escaping closures, `memo`/`forwardRef`/`observer` components, JSX & compound components, handler props, abstract/interface/overload folding, getters, DI constructor properties, type-only import elision, Jest/Vitest blocks |
| **JavaScript / JSX** | `.js`, `.mjs`, `.cjs`, `.jsx` | ES/CommonJS imports, barrels, nested functions & returned closures, object-literal namespaces, test blocks |
| **Python** | `.py`, `.pyi` | Monorepo `pyproject.toml`/`src/` roots, `__init__.py` & facade barrels, `self.*`/`cls.*`/`super().*` inheritance, callbacks/default params/value refs, Celery `.delay()`/`.apply_async()`, static class refs, framework-aware `dead` decorators |
| **Go** | `.go` | Receiver methods, `go.mod` module prefixes, same-package sibling visibility, embedded struct fields, sentinels |
| **C / C++** | `.c`, `.h`, `.cc`, `.cpp`, `.cxx`, `.hpp`, `.hh`, `.hxx` | `#include`, pointer/reference declarators, namespaces, `Class::method`, `ptr->method()` calls |
| **C# / Java** | `.cs`, `.java` | Classes, records, structs, interfaces, enums, `using`/`import`, method invocations |
| **Ruby** | `.rb` | Classes with superclass inheritance, modules, `def`/`def self.*`, `require`/`require_relative` |
| **PHP** | `.php` | Classes, interfaces, traits, enums, `use` namespace imports, `$obj->method()` / `Class::method()` |
| **PowerShell / Shell** | `.ps1`, `.psm1`, `.sh`, `.bash`, `.zsh` | Function/filter outlines, body FTS5 search, and intra-script call edges |
| **SQL** | `.sql` | `CREATE TABLE/VIEW/INDEX/TRIGGER/FUNCTION/PROCEDURE` and `ALTER TABLE` outlines & search |
| **Markdown** | `.md`, `.mdx` | Heading structure and doc-to-code symbol references |

---

## Storage Hygiene & Daily Maintenance

- **Clean `git status`:** By default, `ripgraph` stores its index at `.ripgraph/index.db` and automatically adds `.ripgraph/` to `.git/info/exclude` (never modifying your tracked `.gitignore`).
- **Global storage option:** Pass `--global` (or set `RIPGRAPH_STORAGE=global`) to keep all indexes outside your repo under `~/.ripgraph/repos/<repo-hash>/index.db`.
- **Zero manual re-indexing:** Every read command (`query`, `impact`, `slice`, `diff`, `path`, `arch`, `map`) automatically checks `HEAD` + dirty files and incrementally syncs only changed files in milliseconds. Add `ripgraph hooks install` (or `ripgraph install --hooks`) for silent background sync on `git commit`, `merge`, `checkout`, and Claude Code edits.

---

## Design Principles

1. **Zero daemon by default** — no background process eating RAM when you aren't using it.
2. **Honest static coverage** — never silently pretend a dynamic call graph is 100% complete; report `exact`, `semantic-verified`, or `partial` with explicit `<unresolved_same_name>` pointers.
3. **Hard token budgets** — every context-packing command respects `--budget` so agents never blow up context windows on large hubs or 1,000-line files.
4. **Local-first privacy** — your source code never leaves your machine (including when Laya is enabled).

---

## Architecture

| Module | Responsibility |
| --- | --- |
| `src/model.rs` | Core types (`Language`, `Symbol`, `GraphEdge`, `ImpactReport`, `RiskTriageItem`, `UnresolvedVerdict`) |
| `src/parser.rs` | Iterative 16-language Tree-sitter + script/SQL/Markdown AST, DI/barrel/macro/type-ref & test-block extractor |
| `src/store.rs` | Incremental SQLite WAL store, `symbols_fts` FTS5 BM25, `file_roles` cache, `.git/info/exclude` & `--global` |
| `src/git.rs` | `.gitignore`-aware parallel walker, `git log` co-change miner & `git diff` hunk parser |
| `src/resolver.rs` | 3-layer import/barrel/workspace/`go.mod`, scoped call, inheritance, route/IPC, test & co-change resolver |
| `src/graph.rs` | Hybrid FTS5 + IDF/PageRank retrieval, Hop 0..4+ impact traversal & BFS `find_shortest_paths` |
| `src/reranker.rs` | Calibrated Laya `/v1/systemone` `choice` engine (risk triage, intent search, call disambiguation, role labels) |
| `src/laya.rs` | 1-command Laya lifecycle manager (`install`, `start`, `stop`, `status`, `logs`) |
| `src/setup.rs` | `ripgraph install` (agent docs + `PostToolUse` hook), `ripgraph hooks`, and `ripgraph doctor` |
| `src/ui.rs` | On-demand 4-view offline local UI explorer (`ripgraph ui`) and `--export` static HTML builder |
| `src/packer.rs` | Hard token-budget XML/MD/JSON packer with water-filling outlines & per-file diversity |
| `src/lib.rs` | Library orchestration (`index_repo`, `sync_files`, `run_query`, `run_impact`, `run_slice`, `run_diff`, `run_path`, `run_arch`, `run_map`, `run_watch`) |
| `src/main.rs` | `clap` CLI entry point |

## Environment Variables

- `RIPGRAPH_LAYA_URL` — overrides `~/.ripgraph/laya/config.json` (default `http://127.0.0.1:8081`)
- `RIPGRAPH_CLEF_URL` — optional Clef-Flash endpoint (default `http://127.0.0.1:8082`)
- `RIPGRAPH_STORAGE=global` — store index under `~/.ripgraph/repos/<hash>/index.db`
- `RIPGRAPH_HOME` — override `~/.ripgraph` base directory

## License

MIT
