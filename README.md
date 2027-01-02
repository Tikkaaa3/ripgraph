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
cargo install --locked ripgraph
```
On Linux with GCC 15 or newer, run it as `CFLAGS=-fjump-tables cargo install --locked ripgraph`: without the flag, GCC makes C, C++, Kotlin, Ruby and Swift files up to three times slower to parse.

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
             coverage="exact" name_only_callers="0" classifier="laya(risk-triage)"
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

`<all_caller_files>` has every direct caller, tests included: one row per calling function, with the lines of its calls. `[recursive]` marks a call in the function's own code. `prod_hop1` counts the calls outside of tests. When the target is a type, `prod_subclasses` counts the places outside of tests that extend it.

Note the `coverage` attribute: `ripgraph` is explicit about static certainty:

- `exact`: these are the direct callers. Each one is backed by an import, a receiver type or same-file scope, and no other call site may reach the target.
  A non-exported function of an ES module can't be called from another file, so same-name call sites in other files never make it `partial`. In C the only function of a name is certain too.
- `complete`: no direct caller is missing, but some of them are guesses: one of several that fit, or linked **by name only** (a unique or low-confidence global name match in another file, with no import behind it). `name_only_callers="N"` counts those by name (a JSON field, and a line in Markdown output), and each one is marked `match="name"` (`[match=name]` in `<all_caller_files>`).
- `partial`: direct callers may be missing, for at least one of these reasons:
  - `<unresolved_same_name>` lists dynamically typed call sites that could not be proven statically. A call site that is already among the callers as a guess is not listed again. A call on an interface that can run more than 10 methods, or in Go one on an interface of a library (`err.Error()`), is here too. The list shows 20 files and counts the others; `--full` shows all.
  - A file the index skipped (over 1.5 MB, or the parser could not read it) calls something with the target's name. The `coverage_note` attribute names that file.
  - The target is an operator, and its uses (`a < b`) are not calls in the syntax tree. The `coverage_note` attribute says so.
  - A C or C++ macro that some code uses calls it (`#define s_malloc zmalloc`). `<unresolved_same_name>` has the line of the `#define`, and the `coverage_note` attribute names the macro, whose uses are not listed.
- `semantic-verified`: Laya confirmed that every unresolved same-name site is noise **and** there are no name-only callers. Laya never upgrades past name-only links.

---

## Core Commands

```bash
# Search by concept, topic, or symbol (FTS5 BM25 + PageRank + optional Laya intent search)
ripgraph query "how does connection pooling handle timeouts" --budget 2500

# Blast-radius impact analysis: callers (default), forward callees, batch JSONL, or exact file:line targeting
ripgraph impact AuthService::save --task "add tenant_id parameter" --depth 3 --budget 3500
ripgraph impact src/models.py:607      # targets the enclosing symbol (e.g. a @property setter vs getter)
ripgraph impact test/app.test.js:40 --direction callees   # JS: a function that starts there (`handler: () => ..`) has its own callees
ripgraph impact ASGIHandler::handle --direction callees --depth 3
ripgraph impact AuthService::save --full   # every caller within 3 steps, in code and in tests, by file (the short answer follows a choice of them)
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
ripgraph path src/Shop.java:42 src/Stock.java:17   # file:line tells overloads in one file apart

# Architecture, Louvain communities, God Nodes, cycles, dead code & structural finder
ripgraph arch --clusters --semantic
ripgraph cycles --level file
ripgraph cycles --level function        # functions that call each other in a circle, each with a shortest one and its lines
ripgraph dead --limit 0                # unused internal symbols, exported ones nothing here uses, and test-only ones (default --limit 80)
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
3. **Dynamic-Call Disambiguation (`<unresolved_same_name>`)** — annotates untyped same-name callsites as `[likely]` or `[unlikely]` without hiding any site, upgrading `coverage` to `"semantic-verified"` when all remaining untyped sites are confirmed noise and no direct caller is a name-only match.
4. **SQLite-Cached Architectural Role Labeling (`ripgraph map --semantic`, `ripgraph arch --semantic`)** — classifies top files into `entrypoint`, `routing`, `auth`, `storage`, `worker`, `config`, `errors`, or `core` and caches results in SQLite keyed by `(file_path, file_hash)` so repeat runs hit cache with zero model calls.

Pass `--classifier none` on any command to force pure structural mode.

---

## On-Demand Offline UI (`ripgraph ui`)

For human exploration and PR reviews, `ripgraph ui` launches a lightweight 3-pane IDE-style local web explorer using Rust's standard `TcpListener` (no background daemon, no external CDN dependencies, exits cleanly on `Ctrl+C`):

- **Architecture Map** — layered Louvain communities and directory modules with curved coupling arrows, circular-dependency red flags, God Nodes strip, and double-click drill-down.
- **Focus-Mode Dependency Graph** — cluster-gravity 2D canvas with `All` / `Cluster` / `1-Hop` / `2-Hop` focus modes, cursor-zoom, draggable nodes, hover dimming, edge-kind filters, and a `Show Tests` toggle.
- **Visual Blast Radius & Call Path Swimlane DAG** — renders `impact` (`Hop 3 → Hop 2 → Hop 1 [Laya Risk colors] → Target → Callees`) and shortest call paths interactively; clicking any node opens its highlighted call-site line in the resizable split Code Drawer.
- **Git Diff Review & Code Health** — live `diff` blast radius with 1-click **Copy Impacted Tests**, plus `dead` (unreferenced, exported but unused here, and test-only) and `cycles` (file/module/function) panels.
- **Power-User Ergonomics** — global `Cmd/Ctrl+K` Command Palette, offline syntax-highlighted Code Slicer, 1-click Copy CLI / VS Code deep-links, and Light/Dark theme toggle.

Need to share a snapshot in a PR or open it completely offline? Run `ripgraph ui --export graph.html` to write a privacy-safe single self-contained HTML file (no local filesystem paths embedded).

---

## Benchmarks (Honest Numbers)

### Head-to-head on a large monorepo: `langgenius/dify`

`dify` is a Python + TypeScript/TSX monorepo with 15.5k files, ~190k symbols and ~980k graph edges. All tools ran on the same Windows machine against the same checkout.

| Tool | Prod files linked (of 1,707) | Call lines linked (of 3,577) | Full index (time, peak RAM) | One-file sync | Per `impact` call |
| :--- | ---: | ---: | :--- | ---: | ---: |
| **ripgraph `v0.14.0`** | **1,707** | **3,546**¹ | **15.3 s, 0.57 GB** | **1.0 s** | **~0.07 s** |
| ripgraph `v0.13.0` | 1,707 | 3,546 | 45.9 s, 0.70 GB | 5.5 s | 0.16–0.20 s |
| ripgraph `v0.12.5` | 1,707 | 3,546 | 99.9 s, 1.44 GB | 90 s | 0.2–0.9 s |
| ripgraph `v0.12.4` | 1,244 | 2,832 | 106–138 s, 1.84 GB | 91.5 s | 3.2 s |
| codebase-memory-mcp | 477 | 998 | 122 s, 3.2 GB | 74 s | 1–4 s |
| Graphify | 1,678 | 2,377 | 435 s, 5.1 GB | 209 s | 5.5 s |

How to read this:
- **The link columns measure recall only.** They count how many known caller files and call lines each tool found; they don't penalize a wrong link. `v0.13.0` deliberately removed about 1,000 name-only guesses on dify, and this table gives no credit for that.
- **The competitors ran with their default settings.** Default result caps and query depth may hold back their recall numbers. codebase-memory-mcp is designed as a long-running server, so its per-call time includes more than a warm query would.
- ¹ **The `v0.14.0` row was measured in a later run with a different harness.** In that run `v0.13.0` indexed dify in 54.1 s (vs 45.9 s above) and synced a one-file edit in 3.1 s (vs 5.5 s above), so compare the timings as ratios. The link counts weren't re-run with the linkage script. They carry over because `v0.14.0` builds the same graph as `v0.13.0`, apart from a few edges that used to flip between runs; this was checked symbol by symbol and edge by edge on 14 repos.

### `v0.13.0` → `v0.14.0` engine speed

Median of 2–3 fresh `index --force` runs per build, same machine, same checkouts. dify and django were measured on the release build. The other rows come from the pre-release build of the same performance work, which indexes at the same speed. DB size includes the new split `index-fts.db`.

| Repository | Language | Full index | Peak RAM | Index DB | No-op sync |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `langgenius/dify` | Python + TS/TSX | 54.1 → **15.3 s** (3.5×) | 690 → 569 MB | 607 → 410 MB | 96 → 58 ms |
| `django/django` | Python | 6.33 → **2.72 s** (2.3×) | 258 → 202 MB | 105 → 74 MB | 68 → 54 ms |
| `nestjs/nest` | TypeScript | 2.68 → **1.16 s** (2.3×) | 178 → 134 MB | 61 → 41 MB | 53 → 25 ms |
| `vitejs/vite` | TypeScript | 1.23 → **0.62 s** (2.0×) | 70 → 59 MB | 16.5 → 13.0 MB | 51 → 30 ms |
| `laravel/framework` | PHP | 2.47 → **1.43 s** (1.7×) | 168 → 121 MB | 57 → 43 MB | 48 → 22 ms |
| `excalidraw/excalidraw` | TSX | 1.71 → **0.99 s** (1.7×) | 136 → 99 MB | 39 → 25 MB | 43 → 18 ms |
| `apache/commons-lang` | Java | 1.25 → **0.81 s** (1.5×) | 98 → 75 MB | 31 → 24 MB | 41 → 18 ms |
| `fmtlib/fmt` | C++ | 0.79 → **0.57 s** (1.4×) | 56 → 50 MB | 4.6 → 3.6 MB | 39 → 17 ms |

On dify, a one-file edit now syncs in 1.0 s (was 3.1 s). `find --name` takes 145 ms (was 1,248 ms) and peaks at 62 MB of RAM (was 399 MB). `map` takes 0.49 s (was 1.53 s), `arch` is at least 2× faster, and `report` peaks at 495 MB of RAM (was 1.44 GB).

### `v0.14.0` → `v0.14.1` precision

`v0.14.1` removes wrong name-only links and adds links that `v0.14.0` missed. Same machine, same checkouts.

**Noise.** Impact on every non-exported function of an ES module (these can't be called from another file):

| Repository | Targets | `partial` coverage | Wrong same-name sites listed from other files |
| :--- | ---: | :--- | :--- |
| `langgenius/dify` | 4,357 | 149 → **2** | 13,458 → **0** |
| `vitejs/vite` | 640 | 46 → **3** | 1,247 → **0** |
| `excalidraw/excalidraw` | 976 | 23 → **0** | 240 → **0** |
| `nestjs/nest` | 262 | 11 → **0** | 48 → **0** |

**Recall.** Files that import an exported function by name and use it, and are linked to it: vite 1,088 → **1,242** of 1,368 (79.5% → 90.8%), because workspace packages whose `exports` point at `dist/` now resolve to `src/`. dify (2,127/2,139), excalidraw (1,473/1,483) and nest (1,372/1,384) are unchanged.

**What changed.**
- Recursive functions no longer link to an identical function in another file.
- A destructured local only follows its key.
- `vi.importActual`, `jest.requireActual`, `importOriginal` and local `import()` helpers count as module loads.
- `importOriginal<typeof import('x')>()` no longer breaks parsing of the rest of a test file: 54 more symbols and 318 call sites moved to the right caller on dify.
- `import X from './X'; export { X }` re-exports work.
- `(cond ? a : b)(x)` links both functions.
- Methods called on external types (`node:worker_threads` `Worker`) don't link to repo methods.
- pytest tests that `import main` from a `tests/` folder resolve the module.

**Cost.** Indexing time is within 1% (dify 13.5 → 13.7 s, summed index stages). Peak RAM is up to 3% higher, and the index DB is up to 3% larger.

### `v0.14.1` → `v0.15.0` languages, links and memory

`v0.15.0` adds Kotlin and Swift, parses C# again, and picks the right function in many more places where several share a name. Sums over 26 public repositories, median of 3 fresh index runs each, same machine, same checkouts:

| | `v0.14.1` | `v0.15.0` | Change |
| :--- | ---: | ---: | ---: |
| Index time | 30.9 s | **22.3 s** | −28% |
| CPU (instructions) | 929.7 billion | **554.8 billion** | −40% |
| Peak RAM (sum of the repositories) | 5,507 MB | **4,642 MB** | −16% |
| Index DB (sum) | 673 MB | **558 MB** | −17% |

For the six C#, Kotlin and Swift repositories the first column is a development build (`640f425`), because `v0.14.1` does not parse them.

**What changed.**
- C and C++: macros, templates, operators, constructors, overloads, and the calls of every `#if` branch.
- Java, Kotlin, Swift and C#: a call goes to the overload that takes its arguments.
- JavaScript: CommonJS modules, objects made by functions, and locals that hold only in their block.
- Ruby: aliases, reopened classes, `new` in a class, and a class with its own `def self.new`.
- A class of one language is not taken for one of another.
- `impact` says that a list of callers is complete only when what is known of every call supports it.
- One bad file no longer stops the whole index. It is skipped with a reason.

**Known limit.** Two classes with the same last name (`RuboCop::CLI` and `RuboCop::Server::CLI`) can still be mixed up in Ruby.

### Correctness and determinism

- **The same input always gives the same output.** Two fresh indexes of each of 14 repos (Python, TS/TSX, JS, Rust, Go, Java, C#, C, C++, Ruby, PHP) give identical graphs and byte-identical output for 11 commands. Every ranking tie is broken by file path, line and name, never by database row order.
- **Incremental sync matches a fresh index.** Randomized edit sequences (renames with cross-file callers, deletes, moves, new directories, barrel re-exports, config changes) on excalidraw, django and dify, each compared to a fresh `index --force`: 0 differences.
- **Test suite:** about 700 tests, including call-graph precision/recall gates (`>= 0.95` F1 across Rust, TS, Python and Go), fuzzing, and the determinism and sync checks above.

### Public retrieval benchmark (SWE-bench Verified)

On 80 stratified SWE-bench Verified issues across 7 repos, `ripgraph query` with no LLM beats a full-repo lexical BM25 baseline on every localization metric: **File Recall@5 80.0% vs 74.9%**, **File MRR@5 67.7% vs 63.5%**, plus **44.0% Function Recall@5**. It does this with **49% fewer tokens** (2,385 vs 4,668) at 76.6 ms p50 latency. Harness and raw predictions: [`benchmarks/public_eval/`](benchmarks/public_eval/README.md).

### Agent study

An earlier 576-run Claude Haiku study (`v0.8.8`, 12 repos, 4 tasks each, 3 trials) compared ripgraph with plain Grep/Read, Graphify and codebase-memory-mcp. Accuracy was about 99% for every tool. ripgraph used **55% fewer turns** (11.2 vs 24–25) at **31% lower cache-normalized cost** than the baseline. A re-run on current versions is planned. Full tables and methodology are in [BENCHMARKING.md](BENCHMARKING.md).

---

## Where `ripgraph` Fits — And Where Other Tools Are Better

Every tool makes real trade-offs. Here is an honest breakdown:

- **Choose `ripgraph`** if you work in a terminal/IDE coding agent (Claude Code, Codex, Cursor, Windsurf, `pi`) and want a **single zero-daemon binary**, fast incremental Tree-sitter indexing, exact blast-radius & git-diff impact analysis, hard token budgets, and optional local semantic triage with Laya.
- **Choose [Graphify](https://github.com/safishamsi/graphify)** if you want a **multimodal knowledge graph** spanning code, PDFs, papers, screenshots, and whiteboard photos, with Obsidian vault and wiki generation.
- **Choose [codebase-memory-mcp](https://github.com/DeusData/codebase-memory-mcp)** if your agent runs in a **strict MCP-only sandbox** without shell access (`ripgraph` intentionally does not ship an MCP server today), or if you need cross-repo graphs, Hybrid LSP type checking, or coverage across 100+ niche languages.

---

## Supported Languages

Ripgraph parses 18 languages natively with 14 Tree-sitter grammars and four built-in structural parsers. No external language server is required.

A program without a file ending (`exe/rubocop`, `scripts/build`) is indexed too when its first line names Python, Ruby, Node or PHP (`#!/usr/bin/env python3`). Files such as `LICENSE`, `Makefile` and `Gemfile` are not opened for that.

| Language | Extensions | Highlights |
| :--- | :--- | :--- |
| **Rust** | `.rs` | `impl` methods, traits and the types that have them, `pub` vs `pub(crate)`, struct/enum/type & GPUI `actions!` references, Cargo workspaces & `tests/`, `cfg_*!` / `pin_project!` re-parsing, `#[cfg(test)]` isolation, macro-aware `dead` (`#[pyfunction]`, `#[no_mangle]`) |
| **TypeScript / TSX** | `.ts`, `.mts`, `.cts`, `.tsx` | Nested `tsconfig.json`/`jsconfig.json` aliases + `"extends"` + JSONC trailing commas, monorepo workspaces, barrels, nested local functions & returned/escaping closures, functions in types and the objects that have them, `memo`/`forwardRef`/`observer` components, JSX & compound components, handler props, abstract/interface/overload folding, getters, DI constructor properties, type-only import elision, Jest/Vitest blocks |
| **JavaScript / JSX** | `.js`, `.mjs`, `.cjs`, `.jsx` | ES/CommonJS imports, barrels, nested functions & returned closures, object-literal namespaces, prototype functions, `.d.ts` declarations of a JS file, test blocks |
| **Python** | `.py`, `.pyi` | Monorepo `pyproject.toml`/`src/` roots, `__init__.py` & facade barrels, `self.*`/`cls.*`/`super().*` inheritance, callbacks/default params/value refs, Celery `.delay()`/`.apply_async()`, static class refs, framework-aware `dead` decorators |
| **Go** | `.go` | Receiver methods, interface methods and the types that implement them, `go.mod` module prefixes, same-package sibling visibility, embedded struct fields, sentinels |
| **C / C++** | `.c`, `.h`, `.cc`, `.cpp`, `.cxx`, `.hpp`, `.hh`, `.hxx` | `#include`, pointer/reference declarators, namespaces, `Class::method`, `ptr->method()` calls |
| **C# / Java** | `.cs`, `.java` | Classes, records, structs, interfaces, enums, `using`/`import`, method invocations, framework-aware `dead` annotations in Java (`@Bean`) |
| **Ruby** | `.rb` | Classes with superclass inheritance & mixins, modules, bare/reopened/self calls, `attr_*`/delegators/`Struct`/`Data`, `require`/`require_relative` |
| **PHP** | `.php` | Classes, interfaces, traits, enums, properties/promoted params/constants, `use` namespace imports, `parent::`/`static::`/`new`/`?->` calls |
| **Kotlin** | `.kt` | Classes, interfaces, enums, objects, companions, extension functions, `expect`/`actual`, packages, Java/Kotlin interop, framework-aware `dead` annotations |
| **Swift** | `.swift` | Classes, structs, enums, actors, protocols, scope-only extensions, `init`/`deinit`/subscripts/properties, Swift 6 `throws(T)`, SPM targets, property wrappers |
| **PowerShell / Shell** | `.ps1`, `.psm1`, `.sh`, `.bash`, `.zsh` | Function/filter outlines, body FTS5 search, and intra-script call edges |
| **SQL** | `.sql` | `CREATE TABLE/VIEW/INDEX/TRIGGER/FUNCTION/PROCEDURE` and `ALTER TABLE` outlines & search |
| **Markdown** | `.md`, `.mdx` | Heading structure and doc-to-code symbol references |

---

## Storage Hygiene & Daily Maintenance

On Windows 11, consider a [Dev Drive with Microsoft Defender performance mode](https://learn.microsoft.com/en-us/windows/dev-drive/) for large repositories. A cold index opens many source files. Performance mode lets Defender scan them asynchronously. Follow your organization’s security policy. Ripgraph makes no changes to antivirus settings.

SQLite may keep `-wal` and `-shm` files next to both index databases between runs. Leave them with their databases, including when moving the index.

- **Clean `git status`:** By default, `ripgraph` stores its index at `.ripgraph/index.db` and automatically adds `.ripgraph/` to `.git/info/exclude` (never modifying your tracked `.gitignore`).
- **Global storage option:** Pass `--global` (or set `RIPGRAPH_STORAGE=global`) to keep all indexes outside your repo under `~/.ripgraph/repos/<repo-hash>/index.db`.
- **Zero manual re-indexing:** Every read command (`query`, `impact`, `slice`, `diff`, `path`, `arch`, `map`) automatically checks `HEAD` + dirty files and incrementally syncs only changed files in milliseconds. Add `ripgraph hooks install` (or `ripgraph install --hooks`) for silent background sync on `git commit`, `merge`, `checkout`, and Claude Code edits.

---

## Design Principles

1. **Zero daemon by default** — no background process eating RAM when you aren't using it.
2. **Honest static coverage** — never silently pretend a dynamic call graph is 100% complete; report `exact`, `complete`, `semantic-verified`, or `partial` with explicit `<unresolved_same_name>` pointers and a `name_only_callers` count of callers linked by name alone.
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
| `src/resolver.rs` | Import/barrel/workspace/`go.mod`, inheritance, route/IPC, test & co-change resolver |
| `src/resolver/calls/` | What each call refers to, one file per kind: receivers, known types, module paths, bare names, constructors, overrides |
| `src/resolver/facts.rs` | What the resolver knows about each language: names too common to follow, overloads, types spread over files |
| `src/call_result.rs` | Why each call has a link or not, which decides between `exact`, `complete` and `partial` |
| `src/graph.rs` | Hybrid FTS5 + IDF/PageRank retrieval & Hop 0..4+ impact traversal |
| `src/store/paths.rs` | `ripgraph path`: the shortest ways between two symbols, also through constructors and overrides |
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
