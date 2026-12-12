"""Local Windows A/B gate. Compare alternating, warmed release binaries."""
import argparse
from collections import defaultdict
import json
from math import comb
import os
from pathlib import Path
from statistics import median

from golden import INDEX, commands
from runner import Runner, checkout, git, write_json


def sample(runner, repo, label, reads, idle, edit_file):
    results = {}

    def record(name, args, window=0):
        data, row = runner.run(repo, args, f"{label}/{name}", idle=window)
        results[name] = {k: row[k] for k in ("wall_ms", "cpu_s", "peak_private_bytes", "peak_rss_bytes")}
        if window:
            # The idle window is fixed. Compare CPU utilization, not timer overshoot.
            results[name]["cpu_s"] *= window * 1000 / results[name].pop("wall_ms")
        else:
            results[name].update({f"stage.{k}": v for k, v in row["stages_ms"].items()})
        return data

    record("index", INDEX)
    record("index_noop", ["index", "--json"])
    record("sync_noop", ["sync", "--json"])
    if not reads:
        reads.update(commands(repo))
    for name, args in reads.items():
        record(name, args)
    if idle:
        record("watch", ["watch"], idle)
    # Force the second-resolution mtime path as well as a real content hash change.
    rel = edit_file or reads["outline"][2]
    file = (repo / rel).resolve()
    if not file.is_relative_to(repo) or not file.is_file():
        raise ValueError(f"Invalid edit target {rel}")
    original, st = file.read_bytes(), file.stat()
    try:
        for i, (name, args) in enumerate((
            ("sync_edit", ["sync", rel, "--json"]),
            ("index_edit", ["index", "--json"]),
        ), 1):
            file.write_bytes(original + b"\n" * i)
            os.utime(file, ns=(st.st_atime_ns, st.st_mtime_ns + i * 2_000_000_000))
            if json.loads(record(name, args))["files_parsed"] != 1:
                raise RuntimeError(f"{name} did not reparse one file")
    finally:
        file.write_bytes(original)
        os.utime(file, ns=(st.st_atime_ns, st.st_mtime_ns))
    return results


def upper_tail(n, slower):
    """Probability of at least this many slower pairs under a fair sign test."""
    return sum(comb(n, k) for k in range(slower, n + 1)) / (1 << n)


def compare(samples, max_pairs=16):
    # Fix the number of trials in advance. Early stopping is only allowed when
    # even losing every remaining pair could no longer reject the null.
    left, right = samples["A"], samples["B"]
    n = len(left)
    if not n or len(right) != n or n > max_pairs:
        raise ValueError("Expected complete, paired rounds")
    report, failures, pending, increases = {}, [], [], []
    commands_seen = set().union(*(s.keys() for s in left + right))
    metrics = {cmd: set().union(*(s.get(cmd, {}).keys() for s in left + right))
               for cmd in commands_seen}
    tests = sum(len(keys - {"peak_rss_bytes"}) for keys in metrics.values())
    cutoff = 0.05 / max(tests, 1)
    if not tests or upper_tail(max_pairs, max_pairs) > cutoff:
        raise ValueError("No metrics or insufficient pair budget for this many comparisons")
    for cmd in sorted(metrics):
        report[cmd] = {}
        for metric in sorted(metrics[cmd]):
            key = f"{cmd}.{metric}"
            a, b = ([r.get(cmd, {}).get(metric) for r in group] for group in (left, right))
            if None in a or None in b:
                report[cmd][metric] = {"missing": True}
                failures.append(key)
                continue
            deltas = [y - x for x, y in zip(a, b)]
            slower = sum(d > 0 for d in deltas)
            item = dict(A=median(a), B=median(b), median_delta=median(deltas),
                        slower_pairs=slower, ties=deltas.count(0))
            report[cmd][metric] = item
            if metric == "peak_rss_bytes":
                continue
            if item["B"] > item["A"]:
                increases.append(key)
            # Ties count as non-losses, including zero-duration stage timers.
            possible = upper_tail(max_pairs, slower + max_pairs - n)
            if n == max_pairs:
                item["p_upper"] = possible
                if possible <= cutoff:
                    failures.append(key)
            elif possible <= cutoff:
                pending.append(key)
    return dict(medians=report, failures=failures, increases=increases, pending=pending,
                pairs=n, planned_pairs=max_pairs, corrected_threshold=cutoff)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("repo", type=Path)
    parser.add_argument("out", type=Path)
    parser.add_argument("--rounds", default=2, type=int, help="Minimum measured pairs")
    parser.add_argument("--max-pairs", default=16, type=int, help="Predeclared sign-test sample size")
    parser.add_argument("--edit-file", help="Repo-relative file for changed index and sync runs")
    parser.add_argument("--idle", default=15, type=float, help="Idle watch seconds (0 skips watch)")
    args = parser.parse_args()
    if args.rounds < 2 or args.max_pairs < args.rounds or args.idle < 0:
        parser.error("Use 2 <= rounds <= max-pairs and a nonnegative idle window")
    args.out.mkdir(parents=True)
    samples = defaultdict(list)
    reads = {}
    with checkout(args.repo) as a, checkout(args.repo) as b:
        head = git(a, "rev-parse", "HEAD")
        if git(b, "rev-parse", "HEAD") != head:
            raise ValueError("Corpus revision changed during checkout")
        sides = [("A", Runner(args.baseline, args.out), a), ("B", Runner(args.candidate, args.out), b)]
        for i in range(args.max_pairs + 1):
            for side, runner, repo in (sides if i == 0 or i % 2 else reversed(sides)):
                label = f"{i or 'warmup'}/{side}"
                print(label, flush=True)
                row = sample(runner, repo, label, reads, args.idle, args.edit_file)
                if i:
                    samples[side].append(row)
            if i < args.rounds:
                continue
            summary = compare(samples, args.max_pairs)
            summary.update(head=head, idle_seconds=args.idle, edit_file=args.edit_file or reads["outline"][2])
            write_json(args.out / "gate.json", summary)
            if summary["failures"] or not summary["pending"]:
                break
    print("Median increases", len(summary["increases"]), "failures", summary["failures"])
    return int(bool(summary["failures"] or summary["pending"]))


if __name__ == "__main__":
    raise SystemExit(main())
