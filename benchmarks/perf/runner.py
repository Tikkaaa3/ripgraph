"""Run ripgraph in disposable Git clones. Process counters come from Windows."""
import ctypes as c
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import time
from contextlib import contextmanager


def git(repo, *args):
    return subprocess.check_output(
        ["git", "-c", "core.hooksPath=NUL", *args], cwd=repo, encoding="utf-8"
    ).strip()


@contextmanager
def checkout(source):
    source = source.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="ripgraph-") as tmp:
        repo = Path(tmp) / source.name
        git(tmp, "clone", "-q", "--no-hardlinks", "--", str(source), str(repo))
        git(repo, "config", "core.hooksPath", "NUL")
        yield repo


def write_json(path, value):
    path.write_text(json.dumps(value, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")


class Memory(c.Structure):
    _fields_ = [("size", c.c_uint32), ("faults", c.c_uint32)] + [
        (field, c.c_size_t) for field in
        ("peak_rss", "rss", "peak_pool", "pool", "peak_nonpaged", "nonpaged",
         "pagefile", "peak_private")
    ]


def memory(handle):
    counters = Memory()
    counters.size = c.sizeof(counters)
    if not c.windll.psapi.GetProcessMemoryInfo(handle, c.byref(counters), counters.size):
        raise c.WinError()
    return counters.peak_rss, counters.peak_private


def cpu_seconds(handle):
    times = (c.c_uint64 * 4)()
    if not c.windll.kernel32.GetProcessTimes(handle, *(c.byref(times, i * 8) for i in range(4))):
        raise c.WinError()
    return (times[2] + times[3]) / 10_000_000


def stages(stderr):
    totals = {}
    for name, ms in re.findall(rb"(?m)^\[ripgraph timings\] stage=(\S+) ms=(\d+)", stderr):
        key = name.decode()
        totals[key] = totals.get(key, 0) + int(ms)
    return totals


class Runner:
    def __init__(self, exe, out):
        self.exe = exe.resolve(strict=True)
        self.out = out
        out.mkdir(parents=True, exist_ok=True)

    def run(self, repo, args, label, *, idle=0, env=None):
        # Files avoid a pipe deadlock while waiting on the process handle.
        with tempfile.TemporaryFile() as stdout, tempfile.TemporaryFile() as stderr:
            start = time.perf_counter()
            with subprocess.Popen(
                [self.exe, *args], cwd=repo, stdout=stdout, stderr=stderr,
                env={**os.environ, "RIPGRAPH_STORAGE": "local", "RIPGRAPH_TIMINGS": "1", **(env or {})},
            ) as proc:
                handle = c.c_void_p(int(proc._handle))
                rss = private = cpu0 = 0
                try:
                    if idle:
                        time.sleep(3)
                        cpu0 = cpu_seconds(handle)
                        start = time.perf_counter()
                    while proc.poll() is None:
                        peak, commit = memory(handle)
                        rss, private = max(rss, peak), max(private, commit)
                        if idle and time.perf_counter() - start >= idle:
                            break
                        try:
                            proc.wait(timeout=0.015)
                        except subprocess.TimeoutExpired:
                            pass
                    elapsed = time.perf_counter() - start
                    cpu = cpu_seconds(handle) - cpu0
                    peak, commit = memory(handle)
                    rss, private = max(rss, peak), max(private, commit)
                    rc = proc.poll()
                finally:
                    if proc.poll() is None:
                        proc.kill()
                        proc.wait()
            stdout.seek(0)
            stderr.seek(0)
            output, err = stdout.read(), stderr.read()
        row = dict(label=label, exe=str(self.exe), args=args, wall_ms=elapsed * 1000,
                   cpu_s=cpu, peak_rss_bytes=rss, peak_private_bytes=private,
                   stages_ms=stages(err), stderr=err.decode(errors="replace"), exit=rc)
        if args == ["stats", "--json"] and rc == 0:
            row["db_bytes"] = json.loads(output)["db_bytes"]
        with (self.out / "runs.jsonl").open("a", encoding="utf-8") as log:
            print(json.dumps(row), file=log)
        if (idle and rc is not None) or (not idle and rc != 0):
            raise RuntimeError(f"{label} exited {rc}: {row['stderr']}")
        if not private or not rss:
            raise RuntimeError(f"{label}: missing memory counters")
        return output, row
