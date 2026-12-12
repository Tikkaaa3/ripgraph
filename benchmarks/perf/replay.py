"""Replay first-parent commits through sync or incremental index and a new database at the same HEAD."""
import argparse
from collections import Counter
from contextlib import closing
import json
from pathlib import Path
import sqlite3
import tempfile

from runner import Runner, checkout, git, write_json

INDEX = ["index", "--force", "--commits", "300", "--json"]


def graph(repo):
    with closing(sqlite3.connect((repo / ".ripgraph/index.db").as_uri() + "?mode=ro", uri=True)) as db:
        files, paths, interfaces = {}, {}, {}
        for fid, path, digest, lang, test, module, lines in db.execute(
            "SELECT id,path,hash,language,is_test,is_module,line_count FROM files"
        ):
            paths[fid] = path
            files[path] = (digest, lang, test, module, lines)
            interfaces[path] = [(lang, test, module)]
        symbols, identities, occurrences = {}, {None: None}, Counter()
        for sid, fid, name, qname, kind, sig, export, test, start, end, doc in db.execute(
            "SELECT id,file_id,name,qualified_name,kind,signature,exported,is_test,"
            "start_line,end_line,doc FROM symbols ORDER BY id"
        ):
            path = paths[fid]
            key = path, qname, kind
            identity = (*key, occurrences[key])
            occurrences[key] += 1
            identities[sid] = identity
            symbols[identity] = (name, sig, export, test, start, end, doc)
            # Keep the original independent projection for validating stored rows.
            interfaces[path].append((name, qname, kind, sig, export, test))
        for table, columns in (
            ("imports", "raw_module,imported_name,alias"),
            ("bindings", "scope_qname,var_name,type_hint"),
            ("field_types", "owner_type,field_name,field_type"),
            ("supertypes", "symbol_qname,supertype_name"),
            ("py_prop_sets", "caller_qname,callee_name"),
        ):
            where = (" WHERE scope_qname IN ('@default_export','<module>') "
                     "OR scope_qname LIKE '@member:%'") if table == "bindings" else ""
            for fid, *values in db.execute(f"SELECT file_id,{columns} FROM {table}{where} ORDER BY rowid"):
                interfaces[paths[fid]].append((table, *values))
        if db.execute("SELECT 1 FROM sqlite_schema WHERE name='edge_details'").fetchone():
            kind_names = {
                0: "calls", 1: "co_change", 2: "doc_mentions", 3: "imports",
                4: "inherits", 5: "references", 6: "route_link", 7: "test_of",
            }
            details = dict(db.execute("SELECT id, text FROM edge_details"))
            edges = Counter(
                (paths[src], paths[dst], identities[a], identities[b], kind_names[kind], weight, line, details[did])
                for src, dst, a, b, kind, weight, line, did in db.execute(
                    "SELECT src_file_id,dst_file_id,src_symbol_id,dst_symbol_id,kind,weight,line,detail_id FROM edges"
                )
            )
        else:
            edges = Counter(
                (paths[src], paths[dst], identities[a], identities[b], kind, weight, line, detail)
                for src, dst, a, b, kind, weight, line, detail in db.execute(
                    "SELECT src_file_id,dst_file_id,src_symbol_id,dst_symbol_id,kind,weight,line,detail FROM edges"
                )
            )
        hashes = {}
        if db.execute("SELECT 1 FROM sqlite_schema WHERE name='resolver_inputs'").fetchone():
            hashes = {paths[fid]: digest.hex() for fid, digest in db.execute(
                "SELECT file_id, hashes FROM resolver_inputs")}
            if hashes.keys() != files.keys() or any(len(h) != 128 for h in hashes.values()):
                raise ValueError("Missing or incomplete resolver fingerprints")
        return dict(files=files, symbols=symbols, interfaces=interfaces, hashes=hashes, edges=edges)


def compare(before, synced, fresh):
    edited = {p for p in before["files"].keys() & fresh["files"].keys()
              if before["files"][p][0] != fresh["files"][p][0]}
    if before.get("hashes") and fresh.get("hashes"):
        # The first 32 bytes describe the cross-file interface.
        preserved = sum(before["hashes"][p][:64] == fresh["hashes"][p][:64] for p in edited)
    else:
        preserved = sum(before["interfaces"][p] == fresh["interfaces"][p] for p in edited)
    diff = {}
    for table in ("files", "symbols", "interfaces", "hashes"):
        a, b = synced.get(table, {}), fresh.get(table, {})
        changed = [key for key in a.keys() | b.keys() if a.get(key) != b.get(key)]
        if changed:
            diff[table] = dict(count=len(changed), sample=sorted(changed)[:3])
    for key, a, b in (("sync_only", synced, fresh), ("fresh_only", fresh, synced)):
        delta = a["edges"] - b["edges"]
        if delta:
            diff[key] = dict(count=delta.total(), kinds=dict(Counter(
                e[4] for e in delta.elements())), sample=delta.most_common(3))
    return dict(diff=diff, edited=len(edited), preserved=preserved,
                previous_edges=before["edges"].total(),
                unchanged_edges=(before["edges"] & synced["edges"]).total())


def step(runner, repo, name, before, paths=(), incremental_index=False):
    args = ["index", "--commits", "300", "--json"] if incremental_index else ["sync", "--json", *paths]
    runner.run(repo, args, name + "/" + args[0])
    synced = graph(repo)
    # Keep the incremental DB across commits, including its FTS sidecar.
    with tempfile.TemporaryDirectory(dir=repo.parent) as tmp:
        live = repo / ".ripgraph"
        saved = Path(tmp) / "synced"
        live.rename(saved)
        try:
            runner.run(repo, INDEX, name + "/fresh")
            result = compare(before, synced, graph(repo))
        finally:
            if live.exists():
                live.rename(Path(tmp) / "fresh")
            saved.rename(live)
    result["revision"] = name
    with (runner.out / "replay.jsonl").open("a", encoding="utf-8") as log:
        print(json.dumps(result), file=log)
    return synced, result


def cases():
    yield "doc", {"guide.md": "# BuildWidget\n", "a.ts": "export function BuildWidget() {}\n",
                  "b.ts": "export function BuildWidget() {}\n"}, {"c.ts": "export function BuildWidget() {}\n"}
    literal = 'const endpoint = "/api/widgets/list";\n'
    yield "route", {f"m{i}.ts": literal for i in range(12)}, {"m12.ts": literal}
    caller = "from child import Child\n\ndef run():\n    obj = Child()\n    obj.work()\n"
    base = "class Base:\n    def work(self):\n        pass\n"
    constructor = "export function Base() {}\nBase.work = function() {};\n"
    use = "import { Child } from './child';\nexport function run() { Child.work(); }\n"
    yield "imported", {
        "parent.js": constructor, "other.js": constructor,
        "child.js": "import { Base } from './parent';\nexport class Child extends Base {}\n",
        "caller.js": use,
    }, {"caller.js": use.replace("Child.work()", "return Child.work()")}
    yield "ancestor", {"parent.py": base + base.replace("Base", "Other"),
                       "middle.py": "from parent import Base\nclass Middle(Base): pass\n",
                       "child.py": "from middle import Middle\nclass Child(Middle): pass\n",
                       "caller.py": caller}, {
                           "middle.py": "from parent import Other\nclass Middle(Other): pass\n"}


def fixtures(runner, incremental_index=False):
    # A missing baseline edge would let a broken fixture pass vacuously.
    expected = {"doc": ("doc_mentions", 2), "route": ("route_link", 132),
                "imported": ("calls", 1), "ancestor": ("calls", 1)}
    for name, initial, changes in cases():
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp)
            git(repo, "init", "-q")
            for path, text in initial.items():
                (repo / path).write_text(text, encoding="utf-8")
            runner.run(repo, INDEX, name + "/initial")
            before = graph(repo)
            kind, count = expected[name]
            actual = sum(n for edge, n in before["edges"].items()
                         if edge[4] == kind and (kind != "calls" or
                         (edge[3] and edge[3][1] == "Base::work")))
            if actual != count:
                raise ValueError(f"{name}: expected {count} initial {kind} edges, found {actual}")
            for path, text in changes.items():
                (repo / path).write_text(text, encoding="utf-8")
            yield step(runner, repo, name, before, changes, incremental_index)[1]


def commits(runner, source, count, incremental_index=False):
    with checkout(source) as repo:
        revisions = git(repo, "rev-list", "--first-parent", f"-{count + 1}", "HEAD").splitlines()
        if len(revisions) <= count:
            raise ValueError(f"Only {len(revisions) - 1} first-parent changes available")
        git(repo, "checkout", "-q", "--detach", revisions.pop())
        runner.run(repo, INDEX, "initial")
        before = graph(repo)
        for rev in reversed(revisions):
            git(repo, "checkout", "-q", "--detach", rev)
            before, result = step(runner, repo, rev, before, incremental_index=incremental_index)
            yield result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exe", type=Path)
    parser.add_argument("out", type=Path)
    parser.add_argument("--repo", type=Path, help="Omit to run only the four synthetic cases")
    parser.add_argument("--count", type=int, default=200)
    parser.add_argument("--incremental-index", action="store_true",
                        help="Exercise non-forced index instead of sync on each revision")
    args = parser.parse_args()
    if args.count < 1:
        parser.error("--count must be positive")
    args.out.mkdir(parents=True)
    runner = Runner(args.exe, args.out)
    results = list(fixtures(runner, args.incremental_index))
    history = list(commits(runner, args.repo, args.count, args.incremental_index)) if args.repo else []
    totals = {k: sum(row[k] for row in history)
              for k in ("edited", "preserved", "previous_edges", "unchanged_edges")}
    totals.update(commits=len(history), mismatches=sum(bool(row["diff"]) for row in history),
                  fixture_diffs=[row["revision"] for row in results if row["diff"]])
    write_json(args.out / "summary.json", totals)
    print(totals)
    return int(bool(totals["mismatches"] or totals["fixture_diffs"]))


if __name__ == "__main__":
    raise SystemExit(main())
