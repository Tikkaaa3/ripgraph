"""E2. Run in isolation on Windows against release variants built by build-grid.ps1."""
import argparse
from pathlib import Path
from statistics import median

from golden import INDEX
from runner import Runner, checkout, git, write_json


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("variants", type=Path)
    parser.add_argument("repo", type=Path)
    parser.add_argument("out", type=Path)
    parser.add_argument("--on-demand", action="store_true", help="Compare lower-commit settings")
    args = parser.parse_args()
    args.out.mkdir(parents=True)
    cases = {"reference": (args.baseline, {})}
    for build in ("v3", "win_direct_tls", "v2"):
        binary = args.variants / f"step3-grid-{build}.exe"
        for delay in ([None] if build == "v2" else [0, 10, 50, 250]):
            env = {} if delay is None else {"MIMALLOC_PURGE_DELAY": str(delay)}
            cases[f"{build}-{delay if delay is not None else 'default'}"] = (binary, env)
    cases["v3-10-system-sqlite"] = (cases["v3-10"][0], {
        "MIMALLOC_PURGE_DELAY": "10", "RIPGRAPH_GRID_SYSTEM_SQLITE": "1",
    })
    if args.on_demand:
        v3 = cases["v3-0"][0]
        v2 = cases["v2-default"][0]
        demand = {"MIMALLOC_PAGE_COMMIT_ON_DEMAND": "1", "MIMALLOC_PURGE_DELAY": "0"}
        cases = {
            "reference": cases["reference"],
            "demand0": (v3, demand),
            "demand10": (v3, {**demand, "MIMALLOC_PURGE_DELAY": "10"}),
            "demand-sqlite": (v3, {**demand, "RIPGRAPH_GRID_SYSTEM_SQLITE": "1"}),
            "v2-0": (v2, {"MIMALLOC_EAGER_COMMIT": "0", "MIMALLOC_PURGE_DELAY": "0"}),
        }
    rows = {name: [] for name in cases}
    with checkout(args.repo) as root:
        head = git(root, "rev-parse", "HEAD")
        for i in range(3):
            for name in (reversed(cases) if i == 2 else cases):
                binary, env = cases[name]
                runner = Runner(binary, args.out)
                _, row = runner.run(root, INDEX, f"{i}/{name}", env=env)
                print(i, name, round(row["wall_ms"]), row["peak_private_bytes"], flush=True)
                if i:
                    rows[name].append(row)
    results = {
        name: {key: median(r[key] for r in samples)
               for key in ("wall_ms", "cpu_s", "peak_private_bytes", "peak_rss_bytes")}
        for name, samples in rows.items()
    }
    limit = results["reference"]["peak_private_bytes"] * 1.05
    eligible = [name for name in cases if name != "reference"
                and results[name]["peak_private_bytes"] <= limit]
    best = min(eligible, key=lambda name: results[name]["wall_ms"], default=None)
    write_json(args.out / "grid.json", dict(head=head, medians=results, limit=limit, best=best))
    print("Fastest within memory limit", best)


if __name__ == "__main__":
    main()
