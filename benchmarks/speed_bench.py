#!/usr/bin/env python3
"""
Tier 4 — Reproducible Engine Speed & Scale Benchmark for ripgraph.

Measures cold index time, DB size, incremental 1-file sync latency (p50/p95),
and core CLI command latencies (`query`, `impact`, `slice`, `arch --clusters`,
`cycles`, `dead`, `report`) on one or more local repositories.

Zero third-party Python dependencies.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import statistics
import subprocess
import time
from pathlib import Path
from typing import Any


def timed_run(args: list[str], cwd: Path, timeout: int = 300) -> tuple[int, str, str, float]:
    t0 = time.perf_counter()
    p = subprocess.run(
        args,
        cwd=str(cwd),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
    )
    dt_ms = (time.perf_counter() - t0) * 1000.0
    return p.returncode, p.stdout, p.stderr, dt_ms


def measure_cmd(args: list[str], cwd: Path, iters: int) -> dict[str, float]:
    times: list[float] = []
    for _ in range(iters):
        rc, _, _, dt = timed_run(args, cwd)
        if rc == 0:
            times.append(dt)
    if not times:
        return {"p50_ms": -1.0, "p95_ms": -1.0, "min_ms": -1.0}
    times.sort()
    return {
        "p50_ms": round(statistics.median(times), 1),
        "p95_ms": round(times[min(len(times) - 1, int(len(times) * 0.95))], 1),
        "min_ms": round(times[0], 1),
    }


def pick_sample_symbol_and_file(ripgraph_bin: str, repo: Path) -> tuple[str, str]:
    rc, out, _, _ = timed_run([ripgraph_bin, "find", "--kind", "fn", "--limit", "5", "--format", "json", "--no-sync"], repo)
    if rc == 0:
        try:
            data = json.loads(out)
            items = data.get("symbols") or data.get("items") or []
            if items:
                first = items[0]
                sym_obj = first.get("symbol") if isinstance(first.get("symbol"), dict) else first
                return (
                    sym_obj.get("qualified_name") or sym_obj.get("name") or "main",
                    sym_obj.get("file_path") or sym_obj.get("path") or "",
                )
        except json.JSONDecodeError:
            pass
    return "main", ""


def bench_repo(ripgraph_bin: str, repo: Path, iters: int) -> dict[str, Any]:
    repo = repo.resolve()
    rg_dir = repo / ".ripgraph"
    if rg_dir.exists():
        shutil.rmtree(rg_dir, ignore_errors=True)

    rc, out, err, cold_ms = timed_run([ripgraph_bin, "index", "--force"], repo)
    if rc != 0:
        raise RuntimeError(f"index failed on {repo}: {err}")
    m = re.search(r"(\d+)\s+files.*?(\d+)\s+symbols.*?(\d+)\s+edges", out + " " + err)
    files_n, syms_n, edges_n = (int(m.group(1)), int(m.group(2)), int(m.group(3))) if m else (0, 0, 0)
    db_path = rg_dir / "index.db"
    db_kb = round(db_path.stat().st_size / 1024.0, 1) if db_path.exists() else 0.0

    sample_sym, sample_file = pick_sample_symbol_and_file(ripgraph_bin, repo)

    # Measure 1-file incremental sync by bumping mtime (zero source edits!)
    one_file_sync_times: list[float] = []
    if sample_file and (repo / sample_file).is_file():
        fp = repo / sample_file
        orig_stat = fp.stat()
        try:
            for i in range(iters):
                os.utime(fp, (orig_stat.st_atime, orig_stat.st_mtime + i + 2))
                rc_s, _, _, dt_s = timed_run([ripgraph_bin, "sync"], repo)
                if rc_s == 0:
                    one_file_sync_times.append(dt_s)
        finally:
            os.utime(fp, (orig_stat.st_atime, orig_stat.st_mtime))
    one_file_sync_times.sort()
    sync_1f_p50 = round(statistics.median(one_file_sync_times), 1) if one_file_sync_times else -1.0

    res = {
        "repo": repo.name,
        "files": files_n,
        "symbols": syms_n,
        "edges": edges_n,
        "cold_index_ms": round(cold_ms, 1),
        "files_per_sec": round(files_n / max(0.001, cold_ms / 1000.0), 1),
        "db_size_kb": db_kb,
        "sync_noop": measure_cmd([ripgraph_bin, "sync"], repo, iters),
        "sync_1file_p50_ms": sync_1f_p50,
        "query": measure_cmd([ripgraph_bin, "query", sample_sym, "--budget", "2000", "--classifier", "none", "--no-sync"], repo, iters),
        "impact": measure_cmd([ripgraph_bin, "impact", sample_sym, "--budget", "2500", "--classifier", "none", "--no-sync"], repo, iters),
        "slice": measure_cmd(
            [ripgraph_bin, "slice", f"{sample_file}:{sample_sym}" if sample_file else sample_sym, "--no-sync"],
            repo,
            iters,
        ),
        "arch_clusters": measure_cmd([ripgraph_bin, "arch", "--clusters", "--no-sync"], repo, iters),
        "cycles": measure_cmd([ripgraph_bin, "cycles", "--no-sync"], repo, iters),
        "dead": measure_cmd([ripgraph_bin, "dead", "--no-sync"], repo, iters),
        "report": measure_cmd([ripgraph_bin, "report", "--no-sync"], repo, iters),
    }
    return res


def main() -> int:
    ap = argparse.ArgumentParser(description="Tier 4 ripgraph engine speed & scale benchmark.")
    ap.add_argument("repos", nargs="+", type=Path, help="One or more local repository paths to benchmark")
    ap.add_argument("--iters", type=int, default=5, help="Iterations per command for p50/p95 (default: 5)")
    ap.add_argument("--ripgraph-bin", default="ripgraph")
    ap.add_argument("--json-out", type=Path)
    args = ap.parse_args()

    rows = [bench_repo(args.ripgraph_bin, r, args.iters) for r in args.repos]
    print("| Repo | Files | Symbols | Edges | Cold Index | DB Size | 1-File Sync p50 | `query` p50 | `impact` p50 | `slice` p50 | `arch --clusters` | `cycles` | `dead` |")
    print("| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |")
    for r in rows:
        print(
            f"| `{r['repo']}` | {r['files']} | {r['symbols']} | {r['edges']} | "
            f"{r['cold_index_ms']:.0f} ms | {r['db_size_kb']:.1f} KB | {r['sync_1file_p50_ms']:.1f} ms | "
            f"{r['query']['p50_ms']:.1f} ms | {r['impact']['p50_ms']:.1f} ms | {r['slice']['p50_ms']:.1f} ms | "
            f"{r['arch_clusters']['p50_ms']:.1f} ms | {r['cycles']['p50_ms']:.1f} ms | {r['dead']['p50_ms']:.1f} ms |"
        )
    if args.json_out:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(json.dumps(rows, indent=2), encoding="utf-8")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
