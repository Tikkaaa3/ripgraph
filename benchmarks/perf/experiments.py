"""Step 1 experiments on a disposable corpus. E9 is part of replay.py."""
import argparse
from collections import Counter
import hashlib
import json
from pathlib import Path
from statistics import median

from golden import INDEX
from runner import Runner, checkout, git, write_json


def measure_workers(runner, repo):
    runs = []
    for i in range(3):
        data, _ = runner.run(repo, ["index"], f"E1/{i}", env={"RIPGRAPH_BENCH_DROP": "1"})
        if i:
            runs.append(json.loads(data))
    return runs


def clusters(runner, repo):
    hashes = Counter()
    for i in range(21):
        data, _ = runner.run(repo, ["arch", "--clusters", "--format", "json", "--no-sync"], f"E11/{i}")
        if i:
            digest = hashlib.sha256(data).hexdigest()
            if digest not in hashes:
                (runner.out / f"arch-{digest}.json").write_bytes(data)
            hashes[digest] += 1
    return hashes


def wal(runner, repos):
    sample = {"0": [], "1": []}
    for i in range(21):
        for mode, rows in sample.items():
            repo = repos[mode]
            data, row = runner.run(repo, ["sync", "--json"], f"E12/{i}/{mode}",
                                   env={"RIPGRAPH_BENCH_WAL": mode})
            if json.loads(data)["files_parsed"]:
                raise RuntimeError("Expected a no-op sync")
            for name in ("index.db-wal", "index-fts.db-wal"):
                if (repo / ".ripgraph" / name).exists() != (mode == "1"):
                    raise RuntimeError(f"Unexpected {name} state for PERSIST_WAL={mode}")
            if i:
                rows.append(row)
    return {mode: {key: median(r[key] for r in rows) for key in
                   ("wall_ms", "cpu_s", "peak_private_bytes", "peak_rss_bytes")}
            for mode, rows in sample.items()}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("probe_dir", type=Path)
    parser.add_argument("repo", type=Path)
    parser.add_argument("out", type=Path)
    args = parser.parse_args()
    args.out.mkdir(parents=True)
    normal = Runner(args.baseline, args.out)
    probe = Runner(args.probe_dir / "ripgraph.exe", args.out)
    sql = Runner(args.probe_dir / "sql_probe.exe", args.out)
    with checkout(args.repo) as repo:
        results = dict(head=git(repo, "rev-parse", "HEAD"))
        results["E1"] = measure_workers(probe, repo)
        data, _ = normal.run(repo, INDEX, "setup")
        if any(run["files"] != json.loads(data)["files_parsed"] for run in results["E1"]):
            raise RuntimeError("Worker-only file count differs from index")
        write_json(args.out / "results.json", results)
        results["E4_E10"] = json.loads(sql.run(repo, [".ripgraph/index.db"], "E4_E10")[0])
        write_json(args.out / "results.json", results)
        results["E11"] = clusters(normal, repo)
        write_json(args.out / "results.json", results)
        # Separate DBs so closing A cannot delete B's persistent WAL.
        with checkout(args.repo) as other:
            normal.run(other, INDEX, "E12/setup")
            results["E12"] = wal(probe, {"0": repo, "1": other})
        write_json(args.out / "results.json", results)


if __name__ == "__main__":
    main()
