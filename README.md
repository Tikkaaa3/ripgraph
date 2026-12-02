# ripgraph

Fast, local-first Rust codebase knowledge graph, SQLite FTS5 hybrid retriever, and token-budgeted context packer for AI coding agents (Claude Code, `pi`, Inkling, etc.).

## Why `ripgraph`?

- **Zero-LSP Tree-sitter AST + 3-Layer Scoped Resolver**: Extracts symbols, exported constants & Python module singletons, signatures, docstrings, body snippets, imports (`tsconfig.json` aliases, monorepo `packages/*/package.json` workspaces, TS/JS `export *` barrels, Python `__init__.py` barrels & `from pkg import submod` submodule imports), per-function local bindings, Rust struct fields, TS constructor parameter properties, Python `self.attr` field types, inheritance-aware `self.*`/`cls.*`/`super().*` resolution, Jest/Vitest/Mocha & Rust `#[cfg(test)]` test links, and cross-stack route/IPC links across **Rust, TypeScript/TSX, JavaScript/JSX, Python, Go, C#, Java, and Markdown**.
- **Incremental SQLite WAL + FTS5 BM25 Store (`.ripgraph/index.db`)**: BLAKE3 content-hashed store with `git status` fast-path sync and built-in **SQLite FTS5 (`porter unicode61`)** weighted `bm25()` search over camelCase/snake_case-split symbol names, paths, signatures, docs, and body snippets.
- **Git Co-Change Coupling**: Mines `git log` for files that change together to surface hidden coupling across tests, schemas, and configs.
- **Bidirectional Adaptive Hop 0 / Hop 1 / Hop 2 / Hop 3+ Impact Analysis**: Emits target code (or a compact OOP class skeleton for large TS/Python/Java/Rust classes), signature-referenced types/enums, exhaustive `<all_caller_files coverage="exact|partial">` grouped by enclosing function/method + line range (with automatic hub test-file compaction and `--include-tests` opt-in), explicit `<unresolved_same_name>` diagnostics, task-aware production-first snippets, Hop 2/3 callers, and multi-hop `<forward_call_chains>` (`--direction callers|callees|both`).
- **Adaptive Local System-1 Reranking (`--classifier auto`)**: Automatically invokes local **Laya 421M (CPU `:8081`)** or **Clef-Flash 9B (GPU `:8082`)** `/v1/systemone` only when needed (gentle `0.35` semantic tie-breaker on conceptual/fuzzy queries and task-aware pre-ranked production hubs), while skipping it on exact symbol lookups (`Type::method` and `Class.method`) for sub-second latency. Gracefully falls back to pure FTS5 + structural PageRank scoring if offline.
- **Pointer-First Context Packing, Batch `slice` & Multi-File `--outline`**: Emits fresh, line-numbered XML / Markdown / JSON strictly capped to `--budget` tokens, with zero test leakage in non-test queries, file/name/directory diversity caps, explicit-range `ripgraph slice`, and compact multi-file `ripgraph slice --outline`.

## CLI Usage

```bash
# Index (or incrementally refresh) a repository
ripgraph index
ripgraph index /path/to/repo --commits 500

# Millisecond incremental sync after editing a file
ripgraph sync src/auth/service.ts

# Hybrid FTS5 BM25 + graph + adaptive Laya query with hard token budget
ripgraph query "how does call resolution handle overloaded methods" --budget 2500

# Blast-radius impact analysis (callers, forward callees, or both)
ripgraph impact AuthService::save --task "add tenantId parameter" --depth 3 --budget 3500
ripgraph impact ASGIHandler::handle --direction callees --depth 3 --budget 2500

# Batch-read multiple symbols, path:line (auto-expanding to enclosing fn), path:start-end, or file outlines
ripgraph slice AuthService::save src/auth/controller.ts:42 src/types.ts:10-45 --budget 3000
ripgraph slice --outline src/handlers/base.py src/handlers/asgi.py --budget 2000

# Compact PageRank AST skeleton map of the codebase
ripgraph map --budget 2500
ripgraph map --focus src/auth --budget 2000

# Show index stats and live Laya/Clef-Flash status
ripgraph stats
```

## Architecture

| Module | Responsibility |
| --- | --- |
| `src/model.rs` | Core data types (`Language`, `Symbol`, `GraphEdge`, `RankedSymbol`, `ImpactReport`) |
| `src/parser.rs` | Multi-language Tree-sitter AST, TS DI/barrel/test-block, body snippet & Markdown extractor |
| `src/store.rs` | Incremental SQLite WAL store + `symbols_fts` FTS5 BM25 search (`.ripgraph/index.db`) |
| `src/git.rs` | `.gitignore`-aware parallel repo walker + `git log` co-change miner |
| `src/resolver.rs` | 3-layer import/barrel/workspace, scoped call, inheritance, route literal, test, doc & co-change resolver |
| `src/graph.rs` | Hybrid FTS5 + IDF/PageRank candidate retrieval & adaptive Hop 0/1/2/3+ impact traversal |
| `src/reranker.rs` | Adaptive `/v1/systemone` gate & batched client for Laya (`:8081`) & Clef-Flash (`:8082`) |
| `src/packer.rs` | Hard token-budget XML/MD/JSON packer with OOP class skeletons & per-file diversity cap |
| `src/lib.rs` | Library orchestration API (`index_repo`, `sync_files`, `run_query`, `run_impact`, `run_slice`, `run_map`) |
| `src/main.rs` | `clap` CLI (`index`, `sync`, `query`, `impact`, `slice`, `map`, `stats`) |

## Environment Variables

- `RIPGRAPH_LAYA_URL` — defaults to `http://127.0.0.1:8081`
- `RIPGRAPH_CLEF_URL` — defaults to `http://127.0.0.1:8082`

## Benchmarking

See [BENCHMARKING.md](BENCHMARKING.md) for our 3-tier evaluation pyramid (Claude Haiku 4-way parallel inner loop, Inkling-2-Mini 64K local-model stress test, and Claude Opus release gate), 4-situation task taxonomy, and strict fairness/trace-audit guardrails.
