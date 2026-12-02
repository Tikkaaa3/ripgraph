# Benchmarking Principles & Methodology

This document records the core engineering principles, evaluation methodology, and lessons learned while benchmarking **`ripgraph`** against **Baseline** (built-in search/read tools), **Graphify**, and **`codebase-memory-mcp`** across multiple languages, codebases, and model tiers.

Our goal is simple and strict: **surpass every baseline and competing code-intelligence tool across accuracy, turns, wall time, input tokens, and cost — in every situation and across languages — without hiding behind benchmark artifacts.**

---

## 1. The 3-Tier Evaluation Pyramid

A critical lesson from our early benchmarks is that **frontier models alone make terrible inner-loop benchmarks** for developer tools. On famous public repos like `django/django`, Claude Opus already has directory layouts and core function paths memorized in its weights; when prompts mention file paths, Opus frequently skips graph tools altogether and fires raw `cat`/`sed`/`awk`/`grep` commands. That masks real bugs in parser spans, closure naming, truncation headers, and ranking.

Conversely, smaller models (local **Inkling-2-Mini 64K** and cloud **Claude Haiku**) cannot brute-force large repos or rely on memorized line numbers. Every defect in a tool's output — a misleading `hop1_truncated` counter, a missing enclosing closure name, or a bloated snippet — immediately surfaces as wasted retries, extra turns, or missed checklist items.

Therefore, we evaluate `ripgraph` using a **3-tier pyramid**:

| Tier | Model / Runtime | Cadence | Execution Mode | Primary Purpose |
|---|---|---|---|---|
| **Tier 1 — Fast Inner Loop** | **Claude Haiku** (`claude -p --model haiku`) | Every iteration (`v0.7.x` → `v0.8.x`) | **4-way parallel across conditions** (~3–5 min/repo) | Rapid, low-quota feedback from a smaller model that genuinely relies on tool output; catches parser/resolver/packer regressions immediately across Python, TS, Rust, etc. |
| **Tier 2 — Small-Context Stress Test** | **Inkling-2-Mini Q2_K_XL** (`64K n_ctx`, `pi` CLI) | Major milestones | **Strictly sequential** (`-np 1` single-slot, ~30–45 min/repo) | Proves context-window discipline (`peak_ctx / 65536`), zero compactions, and native structured tool ergonomics (`ripgraph.ts` vs lean MCP `--tool-profile=scout`). |
| **Tier 3 — Frontier Release Gate** | **Claude Opus** (`claude -p --model opus`) | Release sign-off (only after Tiers 1–2 sweep) | Sequential or 4-way parallel | Confirms frontier reasoning models also win on accuracy, turns, wall time, and cache-normalized cost without wasting 5-hour quota during dev iteration. |

---

## 2. The 4-Situation Task Taxonomy

Every benchmark repository is evaluated across **4 distinct engineering situations** so a tool cannot game only one query pattern:

1. **`sit1-exact` — Exact Blast Radius (Breaking Signature Change):**
   Exact symbol definition, return/error types, exhaustive Hop-1 production + test callers, and Hop-2/Hop-3 transitive chains. Tests parser accuracy, call resolution, closure/decorator fidelity, and `<all_caller_files coverage="exact|partial">`.
2. **`sit2-conceptual` — Conceptual / Architectural Understanding:**
   Natural-language question spanning multiple subsystems (e.g., circular DI / lazy model refs / replay protection) without a single starting symbol. Tests hybrid FTS5 BM25 + PPR + Laya reranking and pointer-first `query` packing.
3. **`sit3-hub` — High-Fan-In Hub Triage:**
   Modifying a heavily called core primitive (`transaction.atomic`, `InstanceWrapper.getInstanceByContextId`, `ItemRecord::fields`). Tests hub truncation, production-first filtering, test compaction, and task-aware Laya reranking.
4. **`sit4-general` — Cross-Cutting Feature Design:**
   Multi-layer architectural implementation plan (e.g., global request/handler timeout across sync + async / HTTP + WS + RPC pipelines). Tests multi-file AST outlines (`slice --outline`), forward call chains (`impact --direction callees|both`), and batched `slice` range reads.

---

## 3. Multi-Repo & Anti-Memorization Discipline

To avoid overfitting to one language or pretraining memorization, we maintain identical pre-indexed copies (`*-run1-baseline`, `*-run2-graphify`, `*-run3-ripgraph`, `*-run4-cbm`) across:

- **Python (`django/django`):** Large real-world OOP/dynamic codebase (`2,943` `.py` files, `46K` symbols) — stress-tests inheritance (`self`/`super`), decorators, nested closures, module singletons, and heavy test directories.
- **TypeScript (`nestjs/nest`):** Multi-package monorepo (`2,434` files, `21K` symbols) — stress-tests DI constructor properties, barrel re-exports, decorators, interfaces, and Jest specs.
- **Rust + TypeScript (Private Multi-Language Workspace):** Private multi-language workspace (**0% pretraining memorization**) — stress-tests Rust macros, inline `#[cfg(test)]` modules, cross-stack Tauri IPC bridges, and zero-memorization discovery.

---

## 4. Non-Negotiable Fairness & Measurement Guardrails

1. **Always audit real tool calls from raw event streams (`stream-json` / `pi --mode json`):**
   - Never trust summary JSON alone. Our graders parse every turn's `tool_use` / `toolCall` events and count real invocations per tool (`ripgraph`, `graphify`, `mcp__codebase-memory-mcp__*`, `Bash`, `Read`, `Grep`, `ToolSearch`).
   - Strip directory paths (`cd .../py-run3-ripgraph`) before matching tool names so `cd` never inflates CLI call counts.
   - If a competing tool was invoked **0 times** (e.g., deferred behind `ToolSearch` or given a wrong tool name), fix its preamble/config and re-run — never claim a win against a misconfigured competitor.
2. **Always report Cache-Normalized Cost alongside Raw Cost:**
   - Anthropic 1-hour ephemeral cache creation (`cc1`) costs ~12–40× more than cache reads (`cr`). A cold vs warm Turn-1 system prompt (`~12–31K` tokens) adds `$0.10–$0.25` of pure timing noise per run.
   - Our graders solve effective per-token rates directly from the traces and compute `norm_cost` by normalizing Turn-1 cold cache creation across all runs, while keeping every Turn 2..N tool payload (`cc`), multi-turn re-reads (`cr`), and output tokens at full price.
3. **Zero contention on local resources during parallel runs:**
   - When running Haiku in parallel, parallelize **across the 4 conditions** (`baseline` + `graphify` + `cbm` + `ripgraph` for Sit 1 concurrently, then Sit 2, etc.) — **never** run multiple `ripgraph` jobs concurrently against local CPU Laya `:8081`.
   - For local Inkling (`llama-server -np 1`), enforce a strict single-instance `.lock` file, verify `http://127.0.0.1:8080/slots` is idle before every run, and add a 2-second cooldown + hard per-run timeout watchdog.
4. **Strict environment isolation:**
   - Use isolated `--agent-dir` configs for `pi` (`--no-session --no-context-files --no-skills --no-prompt-templates --no-themes`) and `--no-session-persistence --strict-mcp-config` for Claude Code so personal `AGENTS.md`, skills, or unrelated MCP servers never leak into any condition.
   - Give every tool its cleanest supported surface (e.g., `codebase-memory-mcp --tool-profile=scout` for 64K local models to cut schema overhead by 54%; exact MCP tool names + `ToolSearch` guidance in Claude Code).
5. **Measure cold indexing cost separately and honestly:**
   - Record wall-clock cold indexing time and on-disk index size for Graphify, `codebase-memory-mcp`, and `ripgraph` on every repo, and run incremental sync checks separately.
6. **Report situation-by-situation, never hide losses inside averages:**
   - Present a compact table for **each situation separately** plus a **Grand Total** table. Any single-situation loss is treated as a signal to dissect turn-by-turn traces and fix the root cause in `ripgraph`.
