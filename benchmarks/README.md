# `ripgraph` Public Benchmarks

Reproducible, zero-private-data benchmark harnesses for `ripgraph`:

- **[`public_eval/`](public_eval/README.md) (Tier 2 + Tier 4):** Zero-cost (`$0`) localization & engine speed evaluation on real public GitHub issues from **SWE-bench Verified**, **SWE-bench Lite**, or any local **LocBench / MULocBench** JSONL file.
- **[`agent_eval/run_swebench_agent_ab.ps1`](agent_eval/run_swebench_agent_ab.ps1) (Tier 3):** Portable multi-model agentic A/B runner (`Baseline` vs. `ripgraph` vs. `ripgraph + Laya`) on any SWE-bench / LocBench JSONL subset.
- **[`speed_bench.py`](speed_bench.py) (Tier 4):** Standalone engine indexing, 1-file incremental sync, and CLI latency (`p50`/`p95`) benchmark for any local repository.
- [Windows regression harness](perf/README.md) compares golden outputs, replays Git history and measures release binaries side by side.

See [`BENCHMARKING.md`](../BENCHMARKING.md) for the full 4-tier methodology and published results.
