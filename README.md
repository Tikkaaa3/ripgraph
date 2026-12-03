# ripgraph

Fast, standalone, zero-daemon Rust codebase knowledge graph, SQLite FTS5 hybrid retriever, and token-budgeted context packer for AI coding agents (Claude Code, Codex, Cursor, Windsurf, `pi`) and human developers.

- **100% standalone & zero-daemon by default** — instant single-binary CLI with automatic `.git/info/exclude` hygiene and zero background processes required.
- **Optional Laya semantic turbocharger** — 1-command `ripgraph laya install && ripgraph laya start` unlocks local `[HIGH]/[MEDIUM]/[SAFE]` breaking-change risk triage, zero-identifier conceptual intent search, dynamic-call disambiguation, and SQLite-cached architectural role labeling.
- **13 languages natively parsed via Tree-sitter** — Rust, TypeScript/TSX, JavaScript/JSX, Python, Go, C#, Java, C, C++, Ruby, PHP, and Markdown.

## Quick Install (Zero-Toolchain)

**macOS / Linux:**
```bash
curl -fsSL https://raw.githubusercontent.com/Tikkaaa3/ripgraph/main/install.sh | sh
```

**Windows (PowerShell):**
```powershell
irm https://raw.githubusercontent.com/Tikkaaa3/ripgraph/main/install.ps1 | iex
```

**From source (Cargo):**
```bash
cargo install --git https://github.com/Tikkaaa3/ripgraph.git --force
```

## 1-Command Repository & Agent Setup

Inside any repository:
```bash
# Wire AI coding agents (CLAUDE.md, AGENTS.md, Cursor, Windsurf) + silent git & Claude auto-sync hooks + index
ripgraph install --agent claude,codex --hooks

# Optional: also install & start the local Laya semantic turbocharger
ripgraph install --agent all --hooks --with-laya

# Check health, freshness, git hygiene, hooks, agent config & Laya status
ripgraph doctor
```

## CLI Usage

```bash
# Index or incrementally refresh (auto-adds .ripgraph/ to .git/info/exclude; or pass --global)
ripgraph index
ripgraph sync src/auth/service.ts

# Hybrid FTS5 BM25 + graph + Laya zero-identifier intent search
ripgraph query "prevent duplicate webhook deliveries" --budget 2500

# Blast-radius impact analysis + Laya [HIGH]/[MEDIUM]/[SAFE] risk triage
ripgraph impact AuthService::save --task "add mandatory tenant_id param" --budget 3500
ripgraph impact ASGIHandler::handle --direction callees --depth 3

# Batch-read symbols, multi-target shorthand (`file:Sym1,Sym2`), line ranges, or outlines
ripgraph slice src/service/orders.rs:create_order,cancel_order src/types.rs:10-45
ripgraph slice --outline src/handlers/base.py src/handlers/asgi.py

# Git diff blast radius, shortest call paths, and module architecture
ripgraph diff                        # working tree vs HEAD (or --base staged / main)
ripgraph path handle_http save_row   # shortest directed call chain
ripgraph arch --semantic             # module graph + cached Laya architectural roles
ripgraph map --semantic              # PageRank AST skeleton map + cached roles

# On-demand 4-view offline web explorer (zero daemon; Ctrl+C to stop) or single-file HTML export
ripgraph ui
ripgraph ui --export graph.html

# Foreground watcher & silent git hooks
ripgraph hooks install               # post-commit, post-merge, post-checkout
ripgraph watch                       # optional foreground polling watcher

# Optional Laya System-1 semantic turbocharger lifecycle
ripgraph laya install                # default ggml-org/Laya-GGUF + llama-server (override with --model / --llama-server)
ripgraph laya start                  # detached start + /health wait
ripgraph laya status                 # endpoint health, latency, PID, paths
ripgraph laya logs --lines 40
ripgraph laya stop
```

## Architecture

| Module | Responsibility |
| --- | --- |
| `src/model.rs` | Core types (`Language`, `Symbol`, `GraphEdge`, `ImpactReport`, `RiskTriageItem`, `UnresolvedVerdict`) |
| `src/parser.rs` | 13-language Tree-sitter AST, DI/barrel/macro/test-block, body snippet & Markdown extractor |
| `src/store.rs` | Incremental SQLite WAL store, `symbols_fts` FTS5 BM25, `file_roles` cache, `.git/info/exclude` & `--global` |
| `src/git.rs` | `.gitignore`-aware parallel repo walker, `git log` co-change miner & `git diff` hunk parser |
| `src/resolver.rs` | 3-layer import/barrel/workspace/go.mod, scoped call, inheritance, route/IPC, test & co-change resolver |
| `src/graph.rs` | Hybrid FTS5 + IDF/PageRank retrieval, Hop 0..4+ impact traversal & BFS `find_shortest_paths` |
| `src/reranker.rs` | Calibrated Laya `/v1/systemone` `choice` engine (risk triage, intent search, call disambiguation, role labels) |
| `src/laya.rs` | 1-command Laya lifecycle manager (`install`, `start`, `stop`, `status`, `logs`) |
| `src/setup.rs` | `ripgraph install` (agent docs + PostToolUse hook), `ripgraph hooks`, and `ripgraph doctor` |
| `src/ui.rs` | On-demand 4-view offline local UI explorer (`ripgraph ui`) and `--export` static HTML builder |
| `src/packer.rs` | Hard token-budget XML/MD/JSON packer with water-filling outlines & per-file diversity |
| `src/lib.rs` | Library orchestration (`index_repo`, `sync_files`, `run_query`, `run_impact`, `run_slice`, `run_diff`, `run_path`, `run_arch`, `run_map`, `run_watch`) |
| `src/main.rs` | `clap` CLI entry point |

## Environment Variables

- `RIPGRAPH_LAYA_URL` — overrides `~/.ripgraph/laya/config.json` (default `http://127.0.0.1:8081`)
- `RIPGRAPH_CLEF_URL` — defaults to `http://127.0.0.1:8082`
- `RIPGRAPH_STORAGE=global` — equivalent to `--global` (`~/.ripgraph/repos/<hash>/index.db`)
- `RIPGRAPH_HOME` — custom base directory for user state (defaults to `~/.ripgraph`)

## Benchmarking

See [BENCHMARKING.md](BENCHMARKING.md) for our 3-tier evaluation pyramid and automated forensic auditing methodology.
