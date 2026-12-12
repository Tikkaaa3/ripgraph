"""Capture three fresh builds, or compare a new binary on fresh or shared indexes."""
import argparse
from contextlib import closing
import json
from pathlib import Path
import re
import shutil
import sqlite3

from runner import Runner, checkout, git, write_json

INDEX = ["index", "--force", "--json"]


def commands(repo):
    with closing(sqlite3.connect((repo / ".ripgraph/index.db").as_uri() + "?mode=ro", uri=True)) as db:
        pair = db.execute("""
            SELECT f.path, a.name, g.path, b.name FROM edges e
            JOIN symbols a ON a.id=e.src_symbol_id JOIN symbols b ON b.id=e.dst_symbol_id
            JOIN files f ON f.id=a.file_id JOIN files g ON g.id=b.file_id
            WHERE e.kind IN ('calls', 0) AND f.is_test=0 AND g.is_test=0 AND a.name<>b.name
              AND a.name GLOB '[A-Za-z]*' AND b.name GLOB '[A-Za-z]*'
            ORDER BY (a.file_id=b.file_id), length(b.name) < 6, f.path, a.name, g.path, b.name LIMIT 1
        """).fetchone()
    if not pair:
        raise ValueError(f"No production call pair in {repo}")
    src, caller, dst, target = pair
    fmt = ["--format", "json", "--no-sync"]
    plain = ["--classifier", "none", *fmt]
    base = "HEAD~1" if int(git(repo, "rev-list", "--count", "HEAD")) > 1 else "HEAD"
    return {
        "query": ["query", target, *plain],
        "impact": ["impact", f"{dst}:{target}", *plain],
        "slice": ["slice", target, *fmt],
        "outline": ["slice", "--outline", src, *fmt],
        "map": ["map", *fmt],
        "stats": ["stats", "--json"],
        "diff": ["diff", "--base", base, *plain],
        "path": ["path", f"{src}:{caller}", f"{dst}:{target}", *fmt],
        "arch": ["arch", "--clusters", *fmt],
        "dead": ["dead", "--include-exported", *fmt],
        "cycles": ["cycles", *fmt],
        "find": ["find", "--kind", "fn", *fmt],
        "report": ["report", "--no-sync"],
        "ui": ["ui", "--export", ".ripgraph/overview.html"],
        "doctor": ["doctor", "--json"],
        "hooks": ["hooks", "status"],
        "install": ["install", "--dry-run"],
        "uninstall": ["uninstall", "--dry-run"],
        "laya": ["laya", "status", "--json"],
    }


def without_ids(value):
    if isinstance(value, dict):
        symbol = "qualified_name" in value and "file_path" in value
        return {key: without_ids(v) for key, v in value.items()
                if not (symbol and key in ("id", "file_id"))}
    if isinstance(value, list):
        return [without_ids(v) for v in value]
    return value


def normalize(name, data, repo, shared=False):
    for root in (json.dumps(str(repo))[1:-1], str(repo), repo.as_posix()):
        data = data.replace(root.encode(), b"<repo>")
    if name in ("index", "sync", "stats", "doctor"):
        key = {"stats": "db_bytes", "doctor": "bytes"}.get(name, "elapsed_ms")
        data = re.sub(rb'("' + key.encode() + rb'":\s*)\d+', rb'\g<1>0', data)
    if shared or name in ("install", "uninstall", "hooks", "report"):
        return data
    if name == "ui":
        # The cluster numbers are semantic. Only file nodes and link endpoints are row IDs.
        prefix, marker, tail = data.partition(b"const STATIC_DATA = ")
        payload, end, suffix = tail.partition(b";\n")
        if not end:
            payload, end, suffix = tail.partition(b";\r\n")
        overview = json.loads(payload)
        paths = {node["id"]: node["path"] for node in overview["nodes"]}
        for node in overview["nodes"]:
            node["id"] = paths[node["id"]]
        for link in overview["links"]:
            for key in ("source", "target"):
                link[key] = paths[link[key]]
        return prefix + marker + json.dumps(overview).encode() + end + suffix
    return json.dumps(without_ids(json.loads(data)), indent=2, ensure_ascii=False).encode()


def capture(runner, repo, dest, name, args):
    data, _ = runner.run(repo, args, f"{dest.name}/{name}")
    if name == "ui":
        export = repo / args[-1]
        data += export.read_bytes()
        export.unlink()
    if not data:
        raise ValueError(f"Empty {name} output")
    (dest / f"{name}.raw").write_bytes(normalize(name, data, repo, True))
    (dest / f"{name}.golden").write_bytes(normalize(name, data, repo))


def differences(expected, actual, suffix, names):
    return [name for name in names if (expected / (name + suffix)).read_bytes()
            != (actual / (name + suffix)).read_bytes()]


def survey(exe, source, out, baseline, shared):
    runner = Runner(exe, out)
    with checkout(source) as repo:
        head = git(repo, "rev-parse", "HEAD")
        if baseline:
            manifest = json.loads((baseline / "manifest.json").read_bytes())
            if head != manifest["head"]:
                raise ValueError(f"{repo.name} HEAD differs from the golden revision")
            reads = manifest["commands"]
        diffs = {}
        for i in range(1 if baseline else 3):
            dest = out / str(i)
            dest.mkdir()
            live = repo / ".ripgraph"
            if shared:
                shutil.copytree(baseline / "db", live)
            else:
                if i:
                    shutil.rmtree(live)
                capture(runner, repo, dest, "index", INDEX)
                capture(runner, repo, dest, "sync", ["sync", "--json"])
            if not i:
                if not baseline:
                    reads = commands(repo)
                    shutil.copytree(live, out / "db")
                write_json(out / "manifest.json", dict(head=head, commands=reads))
            for name, args in reads.items():
                capture(runner, repo, dest, name, args)
            if baseline or i:
                names = list(reads) if shared else ["index", "sync", *reads]
                diffs[str(i)] = differences((baseline or out) / "0", dest,
                                             ".raw" if shared else ".golden", names)
        write_json(out / "differences.json", diffs)
        print(source.name, head, diffs, flush=True)
        return any(diffs.values())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exe", type=Path)
    parser.add_argument("out", type=Path)
    parser.add_argument("repos", type=Path, nargs="+")
    parser.add_argument("--against", type=Path)
    parser.add_argument("--shared", action="store_true", help="Compare reads using saved DB copies")
    args = parser.parse_args()
    if args.shared and not args.against:
        parser.error("--shared requires --against")
    args.out.mkdir(parents=True)
    failed = False
    for source in args.repos:
        baseline = args.against / source.name if args.against else None
        failed |= survey(args.exe, source.resolve(), args.out / source.name, baseline, args.shared)
    return int(failed)


if __name__ == "__main__":
    raise SystemExit(main())
