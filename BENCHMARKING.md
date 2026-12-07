# Benchmarking Principles & Methodology

This document records the engineering principles, evaluation methodology, and lessons learned while benchmarking **`ripgraph`** against **Baseline** (built-in search/read tools), **Graphify**, and **`codebase-memory-mcp`** across multiple languages, codebases, and model tiers.

My goal is simple and strict: **surpass every baseline and competing code-intelligence tool across accuracy, turns, wall time, input tokens, and cost — in every situation and across languages — without hiding behind benchmark artifacts.**

---

## 1. The 3-Tier Evaluation Pyramid

A key lesson from my early benchmarks is that **frontier models alone make weak inner-loop benchmarks** for developer tools. On well-known public repos like `django/django`, Claude Opus already has directory layouts and core function paths memorized in its weights; when prompts mention file paths, Opus often skips graph tools altogether and fires raw `cat`/`sed`/`awk`/`grep` commands. That masks real bugs in parser spans, closure naming, truncation headers, and ranking.

Conversely, smaller models (local **Inkling-2-Mini 64K** and cloud **Claude Haiku**) cannot brute-force large repos or rely on memorized line numbers. Every defect in a tool's output — a misleading `hop1_truncated` counter, a missing enclosing closure name, or a bloated snippet — immediately surfaces as wasted retries, extra turns, or missed checklist items.

Therefore, I evaluate `ripgraph` using a **3-tier pyramid**:

| Tier | Model / Runtime | Cadence | Execution Mode | Primary Purpose |
|---|---|---|---|---|
| **Tier 1 — Fast Inner Loop** | **Claude Haiku** (`claude -p --model haiku`) | Every iteration (`v0.7.x` → `v0.10.x`) | **4-way parallel across conditions** (~3–5 min/repo) | Rapid, low-quota feedback from a smaller model that genuinely relies on tool output; catches parser/resolver/packer regressions immediately across Rust, Go, Python, and TypeScript. |
| **Tier 2 — Small-Context Stress Test** | **Inkling-2-Mini Q2_K_XL** (`64K n_ctx`, `pi` CLI) | Major milestones | **Strictly sequential** (`-np 1` single-slot, ~30–45 min/repo) | Proves context-window discipline (`peak_ctx / 65536`), zero compactions, and structured tool ergonomics. |
| **Tier 3 — Frontier Release Gate** | **Claude Opus** (`claude -p --model opus`) | Release sign-off (only after Tiers 1–2 sweep) | Sequential or 4-way parallel | Confirms frontier reasoning models also win on accuracy, turns, wall time, and cache-normalized cost without burning 5-hour quota during dev iteration. |

---

## 2. The 4-Situation Task Taxonomy

Every benchmark repository is evaluated across **4 distinct engineering situations** so a tool cannot game only one query pattern:

1. **`sit1-exact` — Exact Blast Radius (Breaking Signature Change):**
   Exact symbol definition, return/error types, exhaustive Hop-1 production + test callers, and Hop-2/Hop-3 transitive chains. Tests parser accuracy, call resolution, closure/decorator fidelity, and `<all_caller_files coverage="exact|partial">`.
2. **`sit2-conceptual` — Conceptual / Architectural Understanding:**
   Natural-language question spanning multiple subsystems (e.g., circular DI, lazy model refs, cooperative scheduling) without a single starting symbol. Tests hybrid FTS5 BM25 + PPR + Laya intent search and pointer-first `query` packing.
3. **`sit3-hub` — High-Fan-In Hub Triage:**
   Modifying a heavily called core primitive (`Handle::current`, `transaction.atomic`, `InstanceWrapper.getInstanceByContextId`). Tests hub truncation, production-first filtering, test compaction, and task-aware Laya risk triage.
4. **`sit4-general` — Cross-Cutting Feature Design:**
   Multi-layer architectural implementation plan across sync/async or HTTP/WS/RPC pipelines. Tests multi-file AST outlines (`slice --outline`), forward call chains (`impact --direction callees|both`), and batched `slice` range reads.

---

## 3. Multi-Repo & Anti-Memorization Discipline

To avoid overfitting to one language or pretraining memorization, I maintain isolated pre-indexed copies (`baseline`, `graphify`, `ripgraph`, `cbm`) across **12 public repositories in 4 languages** (plus private zero-memorization testing):

- **Rust:** `tokio-rs/tokio`, `tokio-rs/axum`, `BurntSushi/ripgrep`
- **Go:** `caddyserver/caddy`, `prometheus/prometheus`, `cli/cli`
- **Python:** `django/django`, `fastapi/fastapi`, `pytest-dev/pytest`
- **TypeScript:** `nestjs/nest`, `vitejs/vite`, `trpc/trpc`
- **Private Multi-Language Workspace (0% pretraining memorization):** Used locally to verify Rust macros, inline `#[cfg(test)]` modules, and cross-stack IPC bridges without any possibility of weight memorization.

---

## 4. Non-Negotiable Fairness & Measurement Guardrails

1. **Always audit real tool calls from raw event streams (`stream-json` / `pi --mode json`):**
   - Never trust summary JSON alone. My grading scripts parse every turn's `tool_use` / `toolCall` events and count real invocations per tool (`ripgraph`, `graphify`, `mcp__codebase-memory-mcp__*`, `Bash`, `Read`, `Grep`, `ToolSearch`).
   - Strip directory paths before matching tool names so `cd` never inflates CLI call counts.
   - If a competing tool was invoked **0 times** due to misconfiguration, fix its preamble/config and re-run — never claim a win against a broken setup.
2. **Always report Cache-Normalized Cost alongside Raw Cost:**
   - Anthropic 1-hour ephemeral cache creation (`cc1`) costs ~12–40× more than cache reads (`cr`). A cold vs warm Turn-1 system prompt (`~12–31K` tokens) adds `$0.10`–`$0.25` of pure timing noise per run.
   - My grading scripts solve effective per-token rates directly from the traces and compute `norm_cost` by normalizing Turn-1 cold cache creation across all runs, while keeping every Turn 2..N tool payload (`cc`), multi-turn re-reads (`cr`), and output tokens at full price.
3. **Zero contention on local resources during parallel runs:**
   - When running Haiku in parallel, parallelize **across the 4 conditions** (`baseline` + `graphify` + `cbm` + `ripgraph` concurrently) — **never** run multiple `ripgraph` jobs concurrently against local CPU Laya `:8081`.
   - For local `llama-server -np 1` benchmarks, enforce a single-instance lock, verify `/slots` is idle before every run, and add a cooldown + hard per-run timeout watchdog.
4. **Strict environment isolation:**
   - Use isolated `--agent-dir` configs for `pi` (`--no-session --no-context-files --no-skills --no-prompt-templates --no-themes`) and `--no-session-persistence --strict-mcp-config` for Claude Code so personal `AGENTS.md`, skills, or unrelated MCP servers never leak into any condition.
   - Give every tool its cleanest supported surface (e.g., `codebase-memory-mcp --tool-profile=scout` for 64K local models; exact MCP tool names + `ToolSearch` guidance in Claude Code).
5. **Measure cold indexing cost separately and honestly:**
   - Record wall-clock cold indexing time and on-disk index size for Graphify, `codebase-memory-mcp`, and `ripgraph` on every repo, and test incremental sync separately.
6. **Report situation-by-situation and run forensic checks:**
   - Present per-repo and per-situation tables alongside the Grand Total table. Inspect outliers (runner quirks, API stalls, CLI errors) openly rather than sweeping them under averages.

---

## 5. The 4-Tier Public Benchmark & Verification Architecture

To keep quality verifiable without burning cloud API budgets on every commit—and to provide independently reproducible public results beyond self-authored tasks—I maintain a 4-tier benchmark stack under [`tests/`](tests/) and [`benchmarks/`](benchmarks/):

| Tier | Location | Cloud LLM Cost | What It Measures |
| :--- | :--- | :---: | :--- |
| **Tier 1 — CI Precision/Recall & Fuzz** | [`tests/precision_recall_tests.rs`](tests/precision_recall_tests.rs) | \$0 | Exact Hop-1 call-graph Precision/Recall/F1 (`>= 0.95`) across Rust/TS/Python/Go, `query` Recall@5/MRR@5 across code + scripts + SQL, multibyte UTF-8 & malformed AST fuzzing, and schema auto-upgrades (`< 1s` on every `cargo test`). |
| **Tier 2 — Public Zero-Cost Retrieval** | [`benchmarks/public_eval/run_public_eval.py`](benchmarks/public_eval/run_public_eval.py) | \$0 | Evaluates `ripgraph query` (standalone and optional Laya) vs. a file-level lexical BM25 baseline on real public GitHub issues from **SWE-bench Verified**, **SWE-bench Lite**, or local **LocBench / MULocBench** JSONL datasets (`File Recall@1/5`, `MRR@5`, `Fn Recall@5`, tokens, p50/p95 latency). |
| **Tier 3 — Multi-Model Agentic A/B** | [`benchmarks/agent_eval/run_swebench_agent_ab.ps1`](benchmarks/agent_eval/run_swebench_agent_ab.ps1) | Metered | Head-to-head agent runs (`Baseline` vs. `ripgraph` vs. `ripgraph + Laya`) across Claude (`haiku`, `sonnet`, `opus`), tracking turns, wall time, cache-normalized cost, tool adoption, and localization accuracy. |
| **Tier 4 — Engine Speed & Scale** | [`benchmarks/speed_bench.py`](benchmarks/speed_bench.py) | \$0 | Cold index time, SQLite DB size, 1-file incremental `sync` p50, and CLI latencies (`query`, `impact`, `slice`, `arch --clusters`, `cycles`, `dead`, `report`). |

### Public SWE-bench Verified Zero-Cost Retrieval Snapshot (80 Stratified Issues, 7 Repos)

Run with `python benchmarks/public_eval/run_public_eval.py --dataset swebench-verified --repos pallets/flask mwaskom/seaborn psf/requests pylint-dev/pylint pytest-dev/pytest sphinx-doc/sphinx pydata/xarray --per-repo-cap 20 --limit 80 --max-scan 500 --with-laya` (full raw predictions in [`benchmarks/public_eval/results/SUMMARY.md`](benchmarks/public_eval/results/SUMMARY.md)):

| System | Tasks | File Recall@1 | File Recall@5 | File Hit@5 | File MRR@5 | Fn Recall@5 | Mean Tokens | Latency p50 | Latency p95 |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `bm25_lexical` (in-RAM top-5 120-line windows) | 80 | 47.0% | 74.9% | 81.2% | 63.5% | 0.0% | 4,668 | 3.4 ms | 6.5 ms |
| `ripgraph_standalone` (`v0.12.0` baseline) | 80 | 32.9% | 67.9% | 72.5% | 51.5% | 36.2% | 2,377 | 103.0 ms | 142.5 ms |
| **`ripgraph_standalone` (lazy loader + `files_fts` + line-to-sym)** | **80** | **48.3%** | **80.0%** | **86.2%** | **67.7%** | **44.0%** | **2,385 (-48.9%)** | **76.6 ms** | **104.6 ms** |
| `ripgraph_laya` (local Laya System-1) | 80 | 46.7% | 78.8% | 85.0% | 66.2% | 44.0% | 2,390 | 76.5 ms | 3,126.4 ms |

- **Decisive win over both `v0.12.0` and full-repo lexical BM25 on every single localization metric** while cutting context tokens nearly in half (`2,385` vs `4,668`, **-48.9%**), delivering **44.0% exact Function Recall@5** (up to **87.5%** on `psf/requests` and **51.0%** on `pydata/xarray`), and cutting cold CLI query latency by **-26%** overall (**-46%** on 826-file `pylint`: `126.9 ms` → `68.8 ms`).
- Per-repository highlights for `ripgraph_standalone` vs. BM25:
  - `pytest-dev/pytest` (19 issues): **60.5% R@1 / 81.6% R@5 / 72.1% MRR@5** (vs. BM25 `52.6% / 65.8% / 60.7%`).
  - `pydata/xarray` (20 issues): **42.5% R@1 / 80.0% R@5 / 67.9% MRR@5 / 51.0% Fn R@5** (vs. BM25 `35.0% R@1 / 61.2% MRR@5`).
  - `sphinx-doc/sphinx` (20 issues): **59.2% R@1 / 75.8% R@5 / 69.3% MRR@5** (vs. BM25 `51.7% / 72.5% / 65.0%`).
  - `psf/requests` (8 issues): **100.0% R@5 / 66.7% MRR@5 / 87.5% Fn R@5** (vs. BM25 `87.5% / 64.6%`).

### Tier 4 Engine Speed Snapshot (Windows, Single Binary, Zero Daemon)

| Repository | Files | Symbols | Edges | Cold Index | Index DB | No-op / 1-File Sync | `cycles` | `dead` | `arch --clusters` |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `ripgraph` (Rust) | 24 | 441 | 3,219 | 258 ms | 2.3 MB | 20.5 ms (1-file) | 15.8 ms | 21.2 ms | 16.2 ms |
| `psf/requests` (Python) | 70 | 595 | 949 | 287 ms | 2.1 MB | 21 ms (no-op) | 14 ms | 17 ms | 14 ms |
| `pallets/flask` (Python) | 88 | 1,645 | 3,413 | 275 ms | 2.8 MB | 28 ms (no-op) | 16 ms | 17 ms | 18 ms |
| `mwaskom/seaborn` (Python) | 156 | 2,694 | 11,509 | 682 ms | 7.5 MB | 37 ms (no-op) | 24 ms | 34 ms | 36 ms |
| `pydata/xarray` (Python) | 161 | 5,167 | 31,913 | 1,126 ms | 14.4 MB | 52 ms (no-op) | 36 ms | 60 ms | 47 ms |
| `pytest-dev/pytest` (Python) | 257 | 5,517 | 26,238 | 1,047 ms | 12.5 MB | 64 ms (no-op) | 36 ms | 50 ms | 45 ms |
| `sphinx-doc/sphinx` (Python) | 612 | 7,983 | 23,158 | 2,234 ms | 18.6 MB | 116 ms (no-op) | 41 ms | 62 ms | 48 ms |
| `pylint-dev/pylint` (Python) | 826 | 6,578 | 9,588 | 1,190 ms | 10.6 MB | 71 ms (no-op) | 30 ms | 39 ms | 34 ms |

> The Tier 2 and Tier 4 snapshots above were taken on `v0.12.x`. For current (`v0.14.0`) engine speed, the dify head-to-head against codebase-memory-mcp and Graphify, and the determinism results, see the [Benchmarks section of the README](README.md#benchmarks-honest-numbers).

---

## 6. Agent Study Archive: 576 Claude Haiku Runs (`v0.8.8`)

This study ran `ripgraph` `v0.8.8` (before the `v0.9.0` Laya upgrade) on the 12 public repositories from section 3. Each repo had the 4 situations from section 2, run 3 times each, for 576 Claude Haiku runs in total. Four setups were compared:

- **Baseline**: standard Claude Code tools (`Grep`, `Glob`, `Read`)
- **Graphify**: a pre-indexed Graphify knowledge graph
- **codebase-memory-mcp (CBM)**: a pre-indexed CBM MCP server
- **ripgraph**: the pre-indexed `ripgraph` CLI

### Grand Total (`N = 144` runs per tool, `mean ± std`)

| Tool | Accuracy | Turns | Wall Time | Input Tokens | Raw Cost | Cache-Norm Cost | Primary Tool Calls / Run |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| **Baseline** | 99.0 ± 4.3% | 25.5 ± 10.1 | 72.6 ± 24.9s | 567.6K ± 272.8K | `$0.0273` | `$0.1079` | 0.0 |
| **Graphify** | 99.5 ± 2.5% | 24.1 ± 8.7 | 79.2 ± 26.7s | 585.3K ± 252.9K | `$0.0237` | `$0.1111` | 2.3 |
| **CBM (MCP)** | 99.3 ± 3.6% | 24.5 ± 9.4 | 65.9 ± 21.5s | 550.1K ± 292.8K | `$0.0236` | `$0.1009` | 1.1 |
| **ripgraph** | **98.9 ± 7.9%\*** | **11.2 ± 5.6** | **54.0 ± 25.4s\*\*** | **377.1K ± 203.3K** | **`$0.0166`** | **`$0.0748`** | **6.2** |

- **\*Accuracy:** `ripgraph` scored a perfect `8/8` in `140/144` runs, the highest perfect-run rate of the 4 tools. One `cli/cli` run scored `1/8` because of a Claude Code runner quirk: a backgrounded `rg` timed out at 120s and overwrote the finished `8/8` answer with a short status note. Without that run, accuracy was **99.5 ± 3.3%**.
- **\*\*Wall time:** one `fastapi` run hit a `283s` Anthropic API retry stall; ripgraph's own tool time in that run was `3.9s`. Without that stall, wall time was **52.7 ± 16.2s**, the lowest variance of the 4 tools.
- **Tool adoption:** agents called `ripgraph` in `143/144` runs (6.2 calls per run). Turns fell by about 55% and cache-normalized cost by about 31% compared with the baseline. Claude Haiku skipped CBM's MCP tools in `101/144` runs (70.1%) and fell back to `Grep`/`Read`. That is largely an effect of how MCP tools are surfaced in Claude Code rather than of CBM's engine.
- **Caveats:** the study is several versions old. It used one model (Haiku), one client (Claude Code), and tasks written by the author. A re-run with current versions of all tools, a second model, and an MCP-native client is planned.
