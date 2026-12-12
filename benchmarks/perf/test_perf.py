import json
import sys
import tempfile
from pathlib import Path
import unittest
from collections import Counter

from gate import compare as gate
from golden import normalize
from replay import compare
from runner import Runner, stages


class GoldenTests(unittest.TestCase):
    def test_shared_ids_and_order(self):
        def data(sid, fid, order):
            return json.dumps({"items": order, "symbol": {
                "file_path": "a.py", "qualified_name": "A", "id": sid, "file_id": fid
            }}).encode()
        repo = Path("example")
        a, b = data(1, 2, ["a", "b"]), data(4, 3, ["a", "b"])
        self.assertEqual(normalize("find", a, repo), normalize("find", b, repo))
        self.assertNotEqual(normalize("find", a, repo, True), normalize("find", b, repo, True))
        self.assertNotEqual(normalize("find", a, repo), normalize("find", data(1, 2, ["b", "a"]), repo))

    def test_measurement_scope(self):
        repo = Path("example")
        a = b'{"db_bytes": 100, "edges": 4}'
        self.assertEqual(normalize("stats", a, repo), normalize("stats", a.replace(b"100", b"221"), repo))
        self.assertNotEqual(normalize("stats", a, repo), normalize("stats", a.replace(b"4", b"5"), repo))
        self.assertEqual(normalize("report", a, repo), a)

    def test_ui_links_keep_direction_and_cluster_ids(self):
        def ui(x, y, cluster=1, reverse=False):
            data = {"nodes": [{"path": "a", "id": x}, {"path": "b", "id": y}],
                    "links": [{"source": y if reverse else x, "target": x if reverse else y}],
                    "clusters": [{"id": cluster}]}
            raw = b"const STATIC_DATA = " + json.dumps(data).encode() + b";\n"
            return normalize("ui", raw, Path("example"))
        self.assertEqual(ui(1, 2), ui(9, 8))
        self.assertNotEqual(ui(1, 2), ui(1, 2, reverse=True))
        self.assertNotEqual(ui(1, 2), ui(1, 2, cluster=3))


class ComparisonTests(unittest.TestCase):
    @unittest.skipUnless(sys.platform == "win32", "Windows process counters")
    def test_process_counters_and_exit_status(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            runner = Runner(Path(sys.executable), root)
            out, row = runner.run(root, ["-c", "print('ok')"], "short")
            self.assertEqual(out.strip(), b"ok")
            self.assertGreater(row["peak_private_bytes"], 0)
            self.assertGreater(row["peak_rss_bytes"], 0)
            self.assertGreaterEqual(row["cpu_s"], 0)
            with self.assertRaisesRegex(RuntimeError, "exited 3"):
                runner.run(root, ["-c", "raise SystemExit(3)"], "bad")
            records = (root / "runs.jsonl").read_text(encoding="utf-8").splitlines()
            self.assertEqual([json.loads(r)["exit"] for r in records], [0, 3])

    def test_edge_multiplicity_and_edit_proxy(self):
        edge = ("a", "b", None, None, "calls", 0.9, 12, "detail")
        old = dict(files={"a": ("old",)}, interfaces={"a": ["x"]}, symbols={}, edges=Counter([edge]))
        synced = dict(old, files={"a": ("new",)}, edges=Counter([edge, edge]))
        fresh = dict(synced, edges=Counter([edge]))
        row = compare(old, synced, fresh)
        self.assertEqual(row["diff"]["sync_only"]["count"], 1)
        self.assertEqual(row["unchanged_edges"], 1)
        self.assertEqual(row["preserved"], 1)
        self.assertFalse(compare(old, fresh, fresh)["diff"])

    def test_gate_records_missing_stages_and_regressions(self):
        a = {"index": {"stage.x": 4, "cpu_s": 1, "peak_private_bytes": 11, "wall_ms": 3}}
        b = {"index": {"cpu_s": 2, "peak_private_bytes": 12, "wall_ms": 2}}
        self.assertFalse(gate({"A": [a], "B": [a]})["failures"])
        self.assertEqual(set(gate({"A": [a] * 16, "B": [b] * 16})["failures"]),
                         {"index.stage.x", "index.cpu_s", "index.peak_private_bytes"})

    def test_gate_confirms_small_repeated_losses_but_not_one_spike(self):
        a = {"find": {"wall_ms": 100}}
        b = {"find": {"wall_ms": 100.001}}
        spike = {"find": {"wall_ms": 700}}
        first = gate({"A": [a, a], "B": [a, spike]})
        self.assertFalse(first["failures"])
        self.assertEqual(first["pending"], ["find.wall_ms"])
        self.assertEqual(first["increases"], ["find.wall_ms"])
        noise = gate({"A": [a] * 16, "B": [spike] + [a] * 15})
        self.assertFalse(noise["failures"] or noise["pending"])
        self.assertEqual(gate({"A": [a] * 16, "B": [b] * 16})["failures"], ["find.wall_ms"])

    def test_gate_corrects_for_multiple_comparisons_and_rejects_missing_data(self):
        a = {"find": {"wall_ms": 1, "cpu_s": 1}}
        b = {"find": {"wall_ms": 2, "cpu_s": 2}}
        # 12/16 slower would pass an uncorrected 5% one-sided test.
        summary = gate({"A": [a] * 16, "B": [b] * 12 + [a] * 4})
        self.assertFalse(summary["failures"])
        self.assertTrue(gate({"A": [a], "B": [{}]})["failures"])
        with self.assertRaises(ValueError):
            gate({"A": [a], "B": []})

    def test_repeated_stages(self):
        line = b"[ripgraph timings] stage=layer2 ms=17 total_ms=31 read_ms=5\n"
        self.assertEqual(stages(line + line), {"layer2": 34})


if __name__ == "__main__":
    unittest.main()
