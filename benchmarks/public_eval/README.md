# `ripgraph` Public Zero-Cost Retrieval & Speed Benchmark (`benchmarks/public_eval/`)

This harness evaluates **`ripgraph query`** (standalone structural + FTS5 + PPR, and optional Laya System-1 reranking) head-to-head against a **pure lexical BM25 baseline** on real public GitHub issues from **SWE-bench Verified**, **SWE-bench Lite**, or any local **LocBench / MULocBench / SWE-bench** JSONL file — at **\$0 cloud LLM API cost**.

It also records **Tier 4 Engine Speed** telemetry (cold index time, SQLite DB size, no-op sync, `cycles`, `dead`, and `arch --clusters` latency) on every repository checked out.

## Requirements
- `ripgraph` on `PATH` (or pass `--ripgraph-bin <path>`)
- Python 3.9+ (zero third-party packages — stdlib only)
- `git` on `PATH`

## Quick Start

Run on 20 real **SWE-bench Verified** issues (auto-fetched from HuggingFace Datasets Server, shallow-cloned to a temporary folder and automatically deleted afterward):

```bash
python benchmarks/public_eval/run_public_eval.py \
  --dataset swebench-verified \
  --repos pallets/flask psf/requests pytest-dev/pytest \
  --limit 20
```

Include optional local **Laya** semantic reranking (`ripgraph laya start`):

```bash
python benchmarks/public_eval/run_public_eval.py \
  --dataset swebench-verified \
  --limit 30 \
  --with-laya
```

Run on any local **LocBench / MULocBench / custom** JSONL file (`{instance_id, repo, base_commit, problem_statement, patch}` or explicit `gold_files`/`gold_symbols`):

```bash
python benchmarks/public_eval/run_public_eval.py \
  --dataset local \
  --input path/to/locbench.jsonl \
  --limit 50
```

## Metrics Reported
- **File Recall@1 / Recall@5 / Hit@5 / MRR@5:** Exact file-level localization against the PR's ground-truth modified source files (excluding test files by default).
- **Fn Recall@5:** Ground-truth modified function/class/method recall resolved from diff hunk headers and checked-out source files.
- **Mean & Median Context Tokens:** Exact `used_tokens` packed by `ripgraph query --budget <B>` vs. reading standard 120-line windows of the top-5 BM25 files.
- **Latency p50 / p95 (ms):** Wall-clock CLI execution latency per query.
- **Tier 4 Speed Table:** Cold index wall time, SQLite `.ripgraph/index.db` size, incremental sync latency, `cycles`, `dead`, and `arch --clusters` wall times.

## Outputs
- `benchmarks/public_eval/results/results.json` — full per-task predictions, gold files/symbols, and timings
- `benchmarks/public_eval/results/SUMMARY.md` — publication-ready Markdown summary tables
