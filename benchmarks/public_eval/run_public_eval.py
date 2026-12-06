#!/usr/bin/env python3
"""
Tier 2 + Tier 4 Public Zero-Cost Retrieval & Engine Speed Benchmark for ripgraph.

Evaluates `ripgraph query` (standalone and optional Laya) vs a pure lexical BM25/rg
baseline on real public GitHub issues from SWE-bench Verified, SWE-bench Lite,
or any local LocBench / MULocBench / SWE-bench JSONL file — at $0 cloud LLM cost.

Metrics:
  - File Recall@1, File Recall@5, File MRR@5
  - Function/Symbol Recall@5 (resolved from gold diff hunks against repo source)
  - Context Tokens (mean & median)
  - Query Latency (p50 & p95 ms)
  - Cold Index Time, DB Size, Incremental Sync Latency, and Graph Analytics Latency

Zero third-party Python dependencies (Python 3.9+ stdlib only).
"""

from __future__ import annotations

import argparse
import collections
import json
import math
import os
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
import urllib.parse
import urllib.request
from pathlib import Path
from typing import Any

HF_DATASETS = {
    "swebench-verified": ("princeton-nlp/SWE-bench_Verified", "default", "test"),
    "swebench-lite": ("princeton-nlp/SWE-bench_Lite", "default", "test"),
}

STOPWORDS = {
    "the", "and", "for", "that", "this", "with", "from", "have", "are", "was",
    "were", "been", "being", "has", "had", "not", "but", "can", "could", "would",
    "should", "will", "shall", "may", "might", "must", "into", "onto", "upon",
    "about", "above", "below", "between", "through", "during", "before", "after",
    "when", "where", "which", "while", "what", "who", "whom", "whose", "why",
    "how", "there", "their", "they", "them", "then", "than", "these", "those",
    "some", "any", "all", "each", "every", "both", "few", "more", "most", "other",
    "such", "only", "own", "same", "also", "just", "very", "here", "does", "did",
    "doing", "done", "make", "made", "using", "used", "use", "like", "instead",
    "expected", "actual", "currently", "however", "because", "since", "still",
    "issue", "problem", "bug", "error", "fix", "fixed", "works", "working",
    "example", "following", "code", "file", "line", "lines", "return", "returns",
    "value", "values", "true", "false", "none", "null", "self", "def", "class",
    "import", "print", "test", "tests", "please", "thanks", "note", "version",
}

CODE_EXTS = {
    ".py", ".rs", ".ts", ".tsx", ".js", ".jsx", ".go", ".java", ".cs",
    ".c", ".h", ".cc", ".cpp", ".hpp", ".rb", ".php", ".ps1", ".sh", ".sql",
}


def run_cmd(
    args: list[str],
    cwd: Path | None = None,
    timeout: int = 180,
    check: bool = False,
) -> tuple[int, str, str, float]:
    t0 = time.perf_counter()
    proc = subprocess.run(
        args,
        cwd=str(cwd) if cwd else None,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
    )
    dt_ms = (time.perf_counter() - t0) * 1000.0
    if check and proc.returncode != 0:
        raise RuntimeError(f"Command failed ({proc.returncode}): {' '.join(args)}\n{proc.stderr[:500]}")
    return proc.returncode, proc.stdout, proc.stderr, dt_ms


def fetch_hf_rows(
    dataset_key: str,
    repos: list[str] | None,
    limit: int,
    max_scan: int = 500,
    per_repo_cap: int | None = None,
) -> list[dict[str, Any]]:
    ds, cfg, split = HF_DATASETS[dataset_key]
    repo_set = {r.lower() for r in repos} if repos else None
    collected: list[dict[str, Any]] = []
    repo_counts: collections.Counter[str] = collections.Counter()
    offset = 0
    page_size = 100

    while len(collected) < limit and offset < max_scan:
        url = (
            "https://datasets-server.huggingface.co/rows?"
            + urllib.parse.urlencode(
                {
                    "dataset": ds,
                    "config": cfg,
                    "split": split,
                    "offset": offset,
                    "length": min(page_size, max_scan - offset),
                }
            )
        )
        req = urllib.request.Request(url, headers={"User-Agent": "ripgraph-public-eval/1.0"})
        with urllib.request.urlopen(req, timeout=30) as resp:
            payload = json.loads(resp.read().decode("utf-8"))
        rows = payload.get("rows", [])
        if not rows:
            break
        for r in rows:
            row = r.get("row", {})
            rk = row.get("repo", "").lower()
            if repo_set and rk not in repo_set:
                continue
            if per_repo_cap and repo_counts[rk] >= per_repo_cap:
                continue
            repo_counts[rk] += 1
            collected.append(row)
            if len(collected) >= limit:
                break
        offset += len(rows)
        if len(rows) < page_size:
            break
    return collected


def load_local_jsonl(path: Path, repos: list[str] | None, limit: int) -> list[dict[str, Any]]:
    repo_set = {r.lower() for r in repos} if repos else None
    out: list[dict[str, Any]] = []
    with path.open("r", encoding="utf-8") as fh:
        for line in fh:
            line = line.strip()
            if not line:
                continue
            row = json.loads(line)
            if repo_set and row.get("repo", "").lower() not in repo_set:
                continue
            out.append(row)
            if len(out) >= limit:
                break
    return out


def is_test_path(p: str) -> bool:
    low = p.lower().replace("\\", "/")
    base = low.rsplit("/", 1)[-1]
    return (
        "/tests/" in f"/{low}"
        or "/test/" in f"/{low}"
        or base.startswith("test_")
        or base.endswith("_test.py")
        or base.endswith("_test.go")
        or base.endswith("_tests.rs")
        or ".test." in base
        or ".spec." in base
    )


def parse_gold_from_patch(patch: str, include_tests: bool = False) -> tuple[list[str], dict[str, list[int]], set[str]]:
    """Return (gold_files, file -> modified_start_lines, header_symbols)."""
    gold_files: list[str] = []
    file_lines: dict[str, list[int]] = collections.defaultdict(list)
    header_syms: set[str] = set()
    cur_file: str | None = None

    for line in patch.splitlines():
        if line.startswith("+++ b/"):
            fp = line[6:].strip()
            if fp != "/dev/null" and (include_tests or not is_test_path(fp)):
                cur_file = fp
                if fp not in gold_files:
                    gold_files.append(fp)
            else:
                cur_file = None
        elif line.startswith("@@ ") and cur_file:
            m = re.match(r"@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@\s*(.*)", line)
            if m:
                old_line = int(m.group(1))
                file_lines[cur_file].append(old_line)
                ctx = m.group(3).strip()
                sm = re.search(r"\b(?:def|class|async def|fn|func|function)\s+([A-Za-z_][A-Za-z0-9_]*)", ctx)
                if sm:
                    header_syms.add(sm.group(1))
    return gold_files, file_lines, header_syms


def resolve_gold_symbols_in_checkout(repo_dir: Path, file_lines: dict[str, list[int]], header_syms: set[str]) -> set[str]:
    """Resolve enclosing def/class/fn/func names around gold hunk lines in the checked-out repo."""
    syms = set(header_syms)
    def_re = re.compile(r"^\s*(?:async\s+def|def|class|pub\s+(?:async\s+)?fn|fn|func|export\s+(?:async\s+)?function|function)\s+([A-Za-z_][A-Za-z0-9_]*)")
    for rel, lines in file_lines.items():
        fp = repo_dir / rel
        if not fp.is_file():
            continue
        try:
            src_lines = fp.read_text(encoding="utf-8", errors="replace").splitlines()
        except OSError:
            continue
        for ln in lines:
            idx = min(max(0, ln - 1), len(src_lines) - 1)
            for back in range(idx, max(-1, idx - 60), -1):
                m = def_re.match(src_lines[back])
                if m:
                    syms.add(m.group(1))
                    break
    return syms


def build_query_from_issue(problem_statement: str, mode: str = "keywords") -> str:
    """Turn a GitHub issue body into a clean, bounded CLI query string."""
    # Remove fenced code blocks that are huge stack traces, keeping inline code identifiers!
    cleaned = re.sub(r"```[\s\S]*?```", " ", problem_statement)
    cleaned = re.sub(r"https?://\S+", " ", cleaned)
    lines = [ln.strip() for ln in cleaned.splitlines() if ln.strip()]
    title = lines[0] if lines else ""

    if mode == "raw":
        text = re.sub(r"\s+", " ", f"{title} {' '.join(lines[1:6])}").strip()
        text = re.sub(r'["\'`$\\<>|;&]', " ", text)
        return text[:260].strip()

    # Extract high-signal tokens: backticked identifiers, CamelCase/snake_case symbols, and title words
    tokens: list[str] = []
    seen: set[str] = set()

    def push_tok(tok: str) -> None:
        t = tok.strip(".,:;()[]{}<>\"'`/\\!?")
        if len(t) < 2 or len(t) > 48:
            return
        low = t.lower()
        if low in STOPWORDS or low.isdigit():
            return
        if low not in seen:
            seen.add(low)
            tokens.append(t)

    # 1. Inline code spans (`Foo.bar`, `model_field`) first
    for span in re.findall(r"`([^`\n]{2,64})`", problem_statement):
        for part in re.findall(r"[A-Za-z_][A-Za-z0-9_.\-/]{1,48}", span):
            # Split dotted/path chains into stem + leaf while keeping identifier signal
            if "/" in part or "." in part:
                pieces = [p for p in re.split(r"[/.]", part) if p]
                for p in pieces[-2:]:
                    push_tok(p)
            else:
                push_tok(part)
            if len(tokens) >= 10:
                break
        if len(tokens) >= 10:
            break

    # 2. Title words
    for w in re.findall(r"[A-Za-z_][A-Za-z0-9_-]{1,40}", title):
        push_tok(w)

    # 3. Body CamelCase / snake_case / domain terms
    body_text = " ".join(lines[1:18])
    for w in re.findall(r"\b(?:[A-Z][a-z0-9]+[A-Z][A-Za-z0-9]*|[a-z]+_[a-z0-9_]+)\b", body_text):
        push_tok(w)
    for w in re.findall(r"[A-Za-z][A-Za-z0-9_]{3,32}", body_text):
        push_tok(w)
        if len(tokens) >= 18:
            break

    return " ".join(tokens[:16])


class LexicalBM25Baseline:
    """Fast pure-lexical file-level BM25 scorer (comparable to rg + BM25 reranking)."""

    def __init__(self, repo_dir: Path) -> None:
        self.repo_dir = repo_dir
        self.doc_tf: dict[str, collections.Counter[str]] = {}
        self.doc_len: dict[str, int] = {}
        self.df: collections.Counter[str] = collections.Counter()
        self.avgdl = 1.0
        self.n_docs = 0
        self._build()

    def _tokenize(self, text: str) -> list[str]:
        raw = re.findall(r"[A-Za-z_][A-Za-z0-9_]{1,40}", text)
        out: list[str] = []
        for t in raw:
            low = t.lower()
            if low not in STOPWORDS:
                out.append(low)
            # Also split camelCase / snake_case for fair lexical recall
            parts = re.findall(r"[A-Z]?[a-z]+|[A-Z]+(?=[A-Z]|$)|[0-9]+", t)
            if len(parts) > 1:
                for p in parts:
                    pl = p.lower()
                    if len(pl) >= 2 and pl not in STOPWORDS:
                        out.append(pl)
        return out

    def _build(self) -> None:
        skip_dirs = {".git", ".ripgraph", "node_modules", "target", "__pycache__", ".venv", "venv", "dist", "build"}
        total_len = 0
        for root, dirs, files in os.walk(self.repo_dir):
            dirs[:] = [d for d in dirs if d not in skip_dirs and not d.startswith(".")]
            for fn in files:
                ext = os.path.splitext(fn)[1].lower()
                if ext not in CODE_EXTS:
                    continue
                fp = Path(root) / fn
                rel = fp.relative_to(self.repo_dir).as_posix()
                if is_test_path(rel):
                    continue
                try:
                    if fp.stat().st_size > 400_000:
                        continue
                    txt = fp.read_text(encoding="utf-8", errors="replace")
                except OSError:
                    continue
                toks = self._tokenize(rel + " " + txt)
                if not toks:
                    continue
                tf = collections.Counter(toks)
                self.doc_tf[rel] = tf
                self.doc_len[rel] = len(toks)
                total_len += len(toks)
                for term in tf:
                    self.df[term] += 1
        self.n_docs = max(1, len(self.doc_tf))
        self.avgdl = max(1.0, total_len / self.n_docs)

    def search(self, query: str, top_k: int = 5) -> tuple[list[str], int, float]:
        t0 = time.perf_counter()
        q_toks = self._tokenize(query)
        scores: dict[str, float] = collections.defaultdict(float)
        k1, b = 1.5, 0.75

        for term in set(q_toks):
            df = self.df.get(term, 0)
            if df == 0:
                continue
            idf = math.log((self.n_docs - df + 0.5) / (df + 0.5) + 1.0)
            for rel, tf_map in self.doc_tf.items():
                tf = tf_map.get(term, 0)
                if tf == 0:
                    continue
                dl = self.doc_len[rel]
                scores[rel] += idf * (tf * (k1 + 1.0)) / (tf + k1 * (1.0 - b + b * dl / self.avgdl))

        ranked = [rel for rel, _ in sorted(scores.items(), key=lambda kv: (-kv[1], kv[0]))[:top_k]]
        # Estimate tokens if reading top-5 matched files (standard 120-line window per file, ~4 chars/tok)
        est_chars = 0
        for rel in ranked:
            fp = self.repo_dir / rel
            try:
                lines = fp.read_text(encoding="utf-8", errors="replace").splitlines()[:120]
                est_chars += sum(len(ln) + 1 for ln in lines)
            except OSError:
                pass
        est_tokens = max(0, est_chars // 4)
        dt_ms = (time.perf_counter() - t0) * 1000.0
        return ranked, est_tokens, dt_ms


def run_ripgraph_query(
    ripgraph_bin: str,
    repo_dir: Path,
    query: str,
    budget: int,
    classifier: str,
) -> tuple[list[str], set[str], int, float]:
    rc, out, err, dt_ms = run_cmd(
        [
            ripgraph_bin,
            "query",
            query,
            "--budget",
            str(budget),
            "--classifier",
            classifier,
            "--format",
            "json",
            "--no-sync",
        ],
        cwd=repo_dir,
        timeout=60,
    )
    if rc != 0:
        return [], set(), 0, dt_ms
    try:
        payload = json.loads(out)
    except json.JSONDecodeError:
        return [], set(), 0, dt_ms

    files: list[str] = []
    syms: set[str] = set()
    for item in payload.get("items", []):
        fp = item.get("path", "")
        if fp and fp not in files:
            files.append(fp)
        sym = item.get("symbol", "")
        if sym:
            syms.add(sym)
            if "::" in sym:
                syms.add(sym.split("::")[-1])
            if "." in sym:
                syms.add(sym.split(".")[-1])
    used_tokens = int(payload.get("used_tokens", 0))
    return files[:5], syms, used_tokens, dt_ms


def benchmark_engine_speed(ripgraph_bin: str, repo_dir: Path) -> dict[str, Any]:
    """Tier 4 speed telemetry: cold index, DB size, incremental sync, cycles, dead, arch --clusters."""
    rg_dir = repo_dir / ".ripgraph"
    if rg_dir.exists():
        shutil.rmtree(rg_dir, ignore_errors=True)

    rc, out, err, cold_ms = run_cmd([ripgraph_bin, "index", "--force"], cwd=repo_dir, timeout=300, check=True)
    db_path = rg_dir / "index.db"
    db_kb = round(db_path.stat().st_size / 1024.0, 1) if db_path.exists() else 0.0

    # Parse `Indexed N files, M symbols, E edges`
    files_n = syms_n = edges_n = 0
    m = re.search(r"(\d+)\s+files.*?(\d+)\s+symbols.*?(\d+)\s+edges", out + " " + err)
    if m:
        files_n, syms_n, edges_n = int(m.group(1)), int(m.group(2)), int(m.group(3))

    _, _, _, sync_noop_ms = run_cmd([ripgraph_bin, "sync"], cwd=repo_dir, timeout=60)
    _, _, _, cycles_ms = run_cmd([ripgraph_bin, "cycles", "--format", "json", "--no-sync"], cwd=repo_dir, timeout=60)
    _, _, _, dead_ms = run_cmd([ripgraph_bin, "dead", "--format", "json", "--no-sync"], cwd=repo_dir, timeout=60)
    _, _, _, arch_ms = run_cmd(
        [ripgraph_bin, "arch", "--clusters", "--format", "json", "--no-sync"],
        cwd=repo_dir,
        timeout=60,
    )

    return {
        "files_total": files_n,
        "symbols_total": syms_n,
        "edges_total": edges_n,
        "cold_index_ms": round(cold_ms, 1),
        "db_size_kb": db_kb,
        "sync_noop_ms": round(sync_noop_ms, 1),
        "cycles_ms": round(cycles_ms, 1),
        "dead_ms": round(dead_ms, 1),
        "arch_clusters_ms": round(arch_ms, 1),
    }


def score_task(
    pred_files: list[str],
    pred_syms: set[str],
    gold_files: list[str],
    gold_syms: set[str],
) -> dict[str, float]:
    gold_set = set(gold_files)
    if not gold_set:
        return {"recall_at_1": 0.0, "recall_at_5": 0.0, "mrr_at_5": 0.0, "fn_recall_at_5": 0.0}

    top1 = set(pred_files[:1])
    top5 = set(pred_files[:5])
    r1 = len(top1 & gold_set) / len(gold_set)
    r5 = len(top5 & gold_set) / len(gold_set)
    hit_any_5 = 1.0 if (top5 & gold_set) else 0.0

    mrr = 0.0
    for idx, fp in enumerate(pred_files[:5]):
        if fp in gold_set:
            mrr = 1.0 / (idx + 1)
            break

    fn_r5 = (len(pred_syms & gold_syms) / len(gold_syms)) if gold_syms else 0.0
    return {
        "recall_at_1": r1,
        "recall_at_5": r5,
        "hit_at_5": hit_any_5,
        "mrr_at_5": mrr,
        "fn_recall_at_5": fn_r5,
    }


def checkout_repo_commit(repo_slug: str, commit: str, work_dir: Path) -> Path:
    repo_dir = work_dir / repo_slug.replace("/", "__")
    url = f"https://github.com/{repo_slug}.git"
    if not repo_dir.exists():
        run_cmd(["git", "init", "-q", str(repo_dir)], check=True)
        run_cmd(["git", "remote", "add", "origin", url], cwd=repo_dir, check=True)
    # Fetch only the exact base_commit shallowly to keep disk & bandwidth tiny
    rc, _, _, _ = run_cmd(["git", "cat-file", "-e", f"{commit}^{{commit}}"], cwd=repo_dir)
    if rc != 0:
        run_cmd(["git", "fetch", "-q", "--depth", "1", "origin", commit], cwd=repo_dir, timeout=240, check=True)
    run_cmd(["git", "checkout", "-q", "--force", commit], cwd=repo_dir, check=True)
    run_cmd(["git", "clean", "-qfd", "-e", ".ripgraph"], cwd=repo_dir)
    return repo_dir


def summarize_system(rows: list[dict[str, Any]], key: str) -> dict[str, float]:
    if not rows:
        return {}
    r1 = statistics.mean(r[key]["recall_at_1"] for r in rows)
    r5 = statistics.mean(r[key]["recall_at_5"] for r in rows)
    hit5 = statistics.mean(r[key]["hit_at_5"] for r in rows)
    mrr = statistics.mean(r[key]["mrr_at_5"] for r in rows)
    fn_rows = [r for r in rows if r["gold_symbols"]]
    fn_r5 = statistics.mean(r[key]["fn_recall_at_5"] for r in fn_rows) if fn_rows else 0.0
    toks = [r[key]["tokens"] for r in rows]
    lats = sorted(r[key]["latency_ms"] for r in rows)
    p50 = statistics.median(lats)
    p95 = lats[min(len(lats) - 1, int(len(lats) * 0.95))]
    return {
        "n": len(rows),
        "recall_at_1": round(r1 * 100.0, 1),
        "recall_at_5": round(r5 * 100.0, 1),
        "hit_at_5": round(hit5 * 100.0, 1),
        "mrr_at_5": round(mrr * 100.0, 1),
        "fn_recall_at_5": round(fn_r5 * 100.0, 1),
        "mean_tokens": round(statistics.mean(toks), 0),
        "median_tokens": round(statistics.median(toks), 0),
        "p50_ms": round(p50, 1),
        "p95_ms": round(p95, 1),
    }


def render_markdown(
    dataset_label: str,
    rg_version: str,
    budget: int,
    query_mode: str,
    systems: list[str],
    task_results: list[dict[str, Any]],
    speed_rows: list[dict[str, Any]],
) -> str:
    lines = [
        f"# Public Zero-Cost Retrieval & Engine Speed Evaluation ({dataset_label})",
        "",
        f"- **ripgraph:** `{rg_version}` | **Tasks:** `{len(task_results)}` | **Query Mode:** `{query_mode}` | **Budget:** `{budget}` tokens | **Cloud LLM Cost:** `$0.00`",
        "",
        "## Aggregate Localization Results",
        "",
        "| System | Tasks | File Recall@1 | File Recall@5 | File Hit@5 | File MRR@5 | Fn Recall@5 | Mean Tokens | Median Tokens | Latency p50 | Latency p95 |",
        "| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |",
    ]
    for sys_key in systems:
        s = summarize_system(task_results, sys_key)
        lines.append(
            f"| `{sys_key}` | {s['n']} | {s['recall_at_1']:.1f}% | {s['recall_at_5']:.1f}% | "
            f"{s['hit_at_5']:.1f}% | {s['mrr_at_5']:.1f}% | {s['fn_recall_at_5']:.1f}% | "
            f"{int(s['mean_tokens'])} | {int(s['median_tokens'])} | {s['p50_ms']:.1f} ms | {s['p95_ms']:.1f} ms |"
        )

    # Per-repo breakdown
    by_repo: dict[str, list[dict[str, Any]]] = collections.defaultdict(list)
    for r in task_results:
        by_repo[r["repo"]].append(r)

    lines += [
        "",
        "## Per-Repository Breakdown",
        "",
        "| Repository | Tasks | System | File Recall@1 | File Recall@5 | File MRR@5 | Fn Recall@5 | Mean Tokens | Latency p50 |",
        "| :--- | ---: | :--- | ---: | ---: | ---: | ---: | ---: | ---: |",
    ]
    for repo, rlist in sorted(by_repo.items()):
        for sys_key in systems:
            s = summarize_system(rlist, sys_key)
            lines.append(
                f"| `{repo}` | {s['n']} | `{sys_key}` | {s['recall_at_1']:.1f}% | "
                f"{s['recall_at_5']:.1f}% | {s['mrr_at_5']:.1f}% | {s['fn_recall_at_5']:.1f}% | "
                f"{int(s['mean_tokens'])} | {s['p50_ms']:.1f} ms |"
            )

    if speed_rows:
        lines += [
            "",
            "## Tier 4 — Engine Indexing & Graph Analytics Speed",
            "",
            "| Repository | Files | Symbols | Edges | Cold Index | Index DB | No-op Sync | `cycles` | `dead` | `arch --clusters` |",
            "| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |",
        ]
        for sp in speed_rows:
            lines.append(
                f"| `{sp['repo']}` | {sp['files_total']} | {sp['symbols_total']} | {sp['edges_total']} | "
                f"{sp['cold_index_ms']:.0f} ms | {sp['db_size_kb']:.1f} KB | {sp['sync_noop_ms']:.0f} ms | "
                f"{sp['cycles_ms']:.0f} ms | {sp['dead_ms']:.0f} ms | {sp['arch_clusters_ms']:.0f} ms |"
            )
    lines.append("")
    return "\n".join(lines)


def main() -> int:
    ap = argparse.ArgumentParser(description="Zero-cost public retrieval & speed benchmark for ripgraph.")
    ap.add_argument("--dataset", choices=["swebench-verified", "swebench-lite", "local"], default="swebench-verified")
    ap.add_argument("--input", type=Path, help="Local JSONL path when --dataset local")
    ap.add_argument("--repos", nargs="*", help="Filter to specific owner/repo slugs (e.g. pallets/flask psf/requests)")
    ap.add_argument("--limit", type=int, default=20, help="Max tasks to evaluate (default: 20)")
    ap.add_argument("--per-repo-cap", type=int, default=None, help="Max tasks per repo for stratified sampling")
    ap.add_argument("--max-scan", type=int, default=500, help="Max HF dataset rows to scan when filtering repos")
    ap.add_argument("--budget", type=int, default=2500, help="ripgraph query token budget (default: 2500)")
    ap.add_argument("--query-mode", choices=["keywords", "raw"], default="keywords")
    ap.add_argument("--with-laya", action="store_true", help="Also benchmark ripgraph query --classifier auto (Laya)")
    ap.add_argument("--ripgraph-bin", default="ripgraph", help="Path to ripgraph executable")
    ap.add_argument("--work-dir", type=Path, help="Optional directory for temporary shallow clones")
    ap.add_argument("--keep-clones", action="store_true", help="Keep cloned repos after evaluation (default: delete)")
    ap.add_argument("--out-dir", type=Path, default=Path("benchmarks/public_eval/results"))
    args = ap.parse_args()

    _, rg_ver, _, _ = run_cmd([args.ripgraph_bin, "--version"], check=True)
    rg_ver = rg_ver.strip()
    print(f"[public_eval] ripgraph={rg_ver} | dataset={args.dataset} | limit={args.limit} | budget={args.budget}")

    if args.dataset == "local":
        if not args.input or not args.input.is_file():
            print("ERROR: --input <file.jsonl> is required for --dataset local", file=sys.stderr)
            return 2
        tasks = load_local_jsonl(args.input, args.repos, args.limit)
        ds_label = args.input.name
    else:
        tasks = fetch_hf_rows(args.dataset, args.repos, args.limit, args.max_scan, args.per_repo_cap)
        ds_label = args.dataset

    if not tasks:
        print("ERROR: No matching tasks loaded.", file=sys.stderr)
        return 1

    # Group by (repo, base_commit) so each checkout is indexed once and reused across sibling issues!
    by_repo: dict[str, list[dict[str, Any]]] = collections.defaultdict(list)
    for t in tasks:
        by_repo[t["repo"]].append(t)

    owned_temp = args.work_dir is None
    work_dir = Path(tempfile.mkdtemp(prefix="ripgraph_pub_eval_")) if owned_temp else args.work_dir
    work_dir.mkdir(parents=True, exist_ok=True)

    systems = ["bm25_lexical", "ripgraph_standalone"]
    if args.with_laya:
        systems.append("ripgraph_laya")

    task_results: list[dict[str, Any]] = []
    speed_rows: list[dict[str, Any]] = []

    try:
        for repo_slug, repo_tasks in by_repo.items():
            print(f"\n=== Repo: {repo_slug} ({len(repo_tasks)} tasks) ===")
            repo_speed_recorded = False
            by_commit: dict[str, list[dict[str, Any]]] = collections.defaultdict(list)
            for t in repo_tasks:
                by_commit[t["base_commit"]].append(t)

            repo_dir: Path | None = None
            for commit, commit_tasks in by_commit.items():
                print(f"  -> Checkout {repo_slug}@{commit[:10]} ({len(commit_tasks)} task(s))")
                repo_dir = checkout_repo_commit(repo_slug, commit, work_dir)

                if not repo_speed_recorded:
                    sp = benchmark_engine_speed(args.ripgraph_bin, repo_dir)
                    sp["repo"] = repo_slug
                    speed_rows.append(sp)
                    repo_speed_recorded = True
                    print(
                        f"     Indexed {sp['files_total']} files, {sp['symbols_total']} syms, {sp['edges_total']} edges "
                        f"in {sp['cold_index_ms']:.0f}ms (DB {sp['db_size_kb']:.1f} KB)"
                    )
                else:
                    run_cmd([args.ripgraph_bin, "index", "--force"], cwd=repo_dir, timeout=300, check=True)

                bm25 = LexicalBM25Baseline(repo_dir)

                for t in commit_tasks:
                    iid = t.get("instance_id", f"{repo_slug}@{commit[:8]}")
                    patch = t.get("patch", "")
                    gold_files = t.get("gold_files")
                    if gold_files is None:
                        gold_files, file_lines, hdr_syms = parse_gold_from_patch(patch)
                        gold_syms = resolve_gold_symbols_in_checkout(repo_dir, file_lines, hdr_syms)
                    else:
                        gold_syms = set(t.get("gold_symbols", []))
                    if not gold_files:
                        continue

                    q = build_query_from_issue(t.get("problem_statement", ""), mode=args.query_mode)

                    bm_files, bm_toks, bm_ms = bm25.search(q, top_k=5)
                    bm_sc = score_task(bm_files, set(), gold_files, gold_syms)
                    bm_sc.update({"tokens": bm_toks, "latency_ms": round(bm_ms, 1), "pred_files": bm_files})

                    rg_files, rg_syms, rg_toks, rg_ms = run_ripgraph_query(
                        args.ripgraph_bin, repo_dir, q, args.budget, "none"
                    )
                    rg_sc = score_task(rg_files, rg_syms, gold_files, gold_syms)
                    rg_sc.update({"tokens": rg_toks, "latency_ms": round(rg_ms, 1), "pred_files": rg_files})

                    row: dict[str, Any] = {
                        "instance_id": iid,
                        "repo": repo_slug,
                        "base_commit": commit[:12],
                        "query": q,
                        "gold_files": gold_files,
                        "gold_symbols": sorted(gold_syms),
                        "bm25_lexical": bm_sc,
                        "ripgraph_standalone": rg_sc,
                    }

                    if args.with_laya:
                        ly_files, ly_syms, ly_toks, ly_ms = run_ripgraph_query(
                            args.ripgraph_bin, repo_dir, q, args.budget, "auto"
                        )
                        ly_sc = score_task(ly_files, ly_syms, gold_files, gold_syms)
                        ly_sc.update({"tokens": ly_toks, "latency_ms": round(ly_ms, 1), "pred_files": ly_files})
                        row["ripgraph_laya"] = ly_sc

                    task_results.append(row)
                    print(
                        f"     {iid:<36} | BM25 R@5={bm_sc['recall_at_5']*100:5.1f}% ({bm_toks:4d}t) "
                        f"| ripgraph R@5={rg_sc['recall_at_5']*100:5.1f}% Fn={rg_sc['fn_recall_at_5']*100:5.1f}% ({rg_toks:4d}t, {rg_ms:5.0f}ms)",
                        flush=True,
                    )

            if repo_dir and not args.keep_clones:
                shutil.rmtree(repo_dir, ignore_errors=True)
    finally:
        if owned_temp and not args.keep_clones:
            shutil.rmtree(work_dir, ignore_errors=True)

    args.out_dir.mkdir(parents=True, exist_ok=True)
    res_json = args.out_dir / "results.json"
    summary_md = args.out_dir / "SUMMARY.md"
    summary_payload = {
        "dataset": ds_label,
        "ripgraph_version": rg_ver,
        "budget": args.budget,
        "query_mode": args.query_mode,
        "aggregate": {k: summarize_system(task_results, k) for k in systems},
        "speed": speed_rows,
        "tasks": task_results,
    }
    res_json.write_text(json.dumps(summary_payload, indent=2), encoding="utf-8")
    md_text = render_markdown(ds_label, rg_ver, args.budget, args.query_mode, systems, task_results, speed_rows)
    summary_md.write_text(md_text, encoding="utf-8")

    print("\n" + md_text)
    print(f"Saved: {res_json} and {summary_md}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
