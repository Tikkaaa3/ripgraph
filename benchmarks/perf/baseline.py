"""Capture warmed per-command reference numbers from one release binary."""
import argparse
from hashlib import sha256
from pathlib import Path
from statistics import median

from gate import sample
from runner import Runner, checkout, git, write_json


def capture(exe, repo, out, rounds, idle, edit_file):
    runner = Runner(exe, out)
    reads = {}
    with checkout(repo) as root:
        head = git(root, "rev-parse", "HEAD")
        sample(runner, root, "warmup", reads, idle, edit_file)
        runs = []
        for i in range(rounds):
            print(repo.name, i + 1, flush=True)
            runs.append(sample(runner, root, str(i + 1), reads, idle, edit_file))
    medians = {}
    for command in runs[0]:
        keys = set().union(*(row[command] for row in runs))
        medians[command] = {
            key: median(row[command][key] for row in runs)
            for key in sorted(keys)
        }
    write_json(out / "baseline.json", dict(
        head=head, sha256=sha256(exe.read_bytes()).hexdigest(), rounds=rounds,
        idle_seconds=idle, edit_file=edit_file or reads["outline"][2],
        commands=reads, medians=medians,
    ))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exe", type=Path)
    parser.add_argument("out", type=Path)
    parser.add_argument("repos", type=Path, nargs="+")
    parser.add_argument("--rounds", default=2, type=int)
    parser.add_argument("--idle", default=15, type=float)
    parser.add_argument("--edit-file", help="Repo-relative file for changed index and sync runs")
    args = parser.parse_args()
    if args.rounds < 2 or args.idle <= 0:
        parser.error("Use at least two measured rounds and a positive watch window")
    args.out.mkdir(parents=True)
    for repo in args.repos:
        repo = repo.resolve()
        capture(args.exe, repo, args.out / repo.name, args.rounds, args.idle, args.edit_file)


if __name__ == "__main__":
    main()
