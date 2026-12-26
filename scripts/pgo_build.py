#!/usr/bin/env python3
"""Self-contained Profile-Guided Optimization (PGO) release builder for ripgraph.

Pipeline:
1. Build an instrumented release binary for the native target with `-Cprofile-generate`.
2. Train it on a disposable copy of ripgraph's own source + multi-language samples.
3. Merge raw LLVM profiles via `llvm-profdata merge`.
4. Build the final release binary into `target/<target>/release/ripgraph[.exe]`
   with `-Cprofile-use=<merged.profdata>` (via `cargo zigbuild` when
   `--zigbuild-target` is passed, keeping Linux glibc portability intact).
"""

import argparse
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path


TS_APP = """\
export interface Service {
  run(id: string): Promise<number>;
}
export class BaseService implements Service {
  async run(id: string): Promise<number> {
    return helper(id).length;
  }
}
export function helper(x: string): string {
  return x.trim().toLowerCase();
}
export const runAll = (svc: BaseService) => svc.run("demo");
"""

TS_WORKER = """\
import { BaseService, helper } from "./app";
export class Worker extends BaseService {
  execute(name: string) {
    return this.run(helper(name));
  }
}
"""

PY_ENGINE = """\
class Engine:
    def compute(self, x: int) -> int:
        return helper_py(x) + 1


def helper_py(n: int) -> int:
    return n * 2


def main():
    e = Engine()
    return e.compute(42)
"""

GO_MAIN = """\
package main

type Runner interface {
	Run(int) int
}

type Impl struct{}

func (Impl) Run(x int) int { return helperGo(x) }
func helperGo(x int) int   { return x + 1 }

func main() {
	var r Runner = Impl{}
	_ = r.Run(1)
}
"""


def run(cmd, *, cwd=None, env=None, quiet=False):
    print("+", " ".join(str(c) for c in cmd), flush=True)
    stdout = subprocess.DEVNULL if quiet else None
    subprocess.run([str(c) for c in cmd], cwd=cwd, env=env, stdout=stdout, check=True)


def find_llvm_profdata():
    sysroot = subprocess.check_output(["rustc", "--print", "sysroot"], text=True).strip()
    exe_name = "llvm-profdata.exe" if os.name == "nt" else "llvm-profdata"
    matches = sorted(Path(sysroot, "lib", "rustlib").rglob(exe_name))
    if not matches:
        raise FileNotFoundError(
            f"Could not find {exe_name} under {sysroot}. Install via: rustup component add llvm-tools"
        )
    return matches[0]


def with_rustflags(base_env, extra_flag):
    env = dict(base_env)
    encoded = env.pop("CARGO_ENCODED_RUSTFLAGS", "")
    raw = env.pop("RUSTFLAGS", "")
    parts = []
    if encoded:
        parts.extend(p for p in encoded.split("\x1f") if p)
    elif raw:
        parts.extend(raw.split())
    parts.append(extra_flag)
    env["CARGO_ENCODED_RUSTFLAGS"] = "\x1f".join(parts)
    return env


def populate_training_corpus(repo_root: Path, train_dir: Path):
    shutil.copytree(repo_root / "src", train_dir / "src")
    if (repo_root / "benchmarks").is_dir():
        shutil.copytree(repo_root / "benchmarks", train_dir / "benchmarks")
    multi = train_dir / "multi_sample"
    multi.mkdir(parents=True, exist_ok=True)
    (multi / "app.ts").write_text(TS_APP, encoding="utf-8")
    (multi / "worker.ts").write_text(TS_WORKER, encoding="utf-8")
    (multi / "engine.py").write_text(PY_ENGINE, encoding="utf-8")
    (multi / "main.go").write_text(GO_MAIN, encoding="utf-8")


def train(inst_exe: Path, train_dir: Path, prof_dir: Path):
    env = dict(os.environ)
    env["RIPGRAPH_STORAGE"] = "local"
    env["LLVM_PROFILE_FILE"] = str(prof_dir / "ripgraph-%p-%m.profraw")

    def step(*args):
        run([inst_exe, *args], cwd=train_dir, env=env, quiet=True)

    step("index", "--force", "--json")
    step("index", "--force", "--json")
    step("sync", "--json")
    app_ts = train_dir / "multi_sample" / "app.ts"
    with app_ts.open("a", encoding="utf-8") as f:
        f.write("\n// pgo edit\n")
    step("sync", "--json")
    step("index", "--json")
    step("stats", "--json")
    step("doctor", "--json")
    step("map", "--format", "json", "--no-sync")
    step("cycles", "--format", "json", "--no-sync")
    step("arch", "--clusters", "--format", "json", "--no-sync")
    step("find", "--kind", "fn", "--format", "json", "--no-sync")
    step("report", "--no-sync")
    step("dead", "--include-exported", "--format", "json", "--no-sync")
    step("query", "GraphStore", "--classifier", "none", "--format", "json", "--no-sync")
    step("slice", "GraphStore", "--format", "json", "--no-sync")
    step("impact", "src/store.rs:GraphStore", "--classifier", "none", "--format", "json", "--no-sync")
    step("ui", "--export", ".ripgraph/overview.html")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", required=True, help="Rust target triple (e.g. x86_64-pc-windows-msvc)")
    parser.add_argument(
        "--zigbuild-target",
        default="",
        help="Optional cargo-zigbuild target with glibc floor (e.g. x86_64-unknown-linux-gnu.2.17)",
    )
    parser.add_argument("--keep-work", action="store_true", help="Keep temporary PGO work directory")
    args = parser.parse_args()

    repo_root = Path(__file__).resolve().parent.parent
    llvm_profdata = find_llvm_profdata()
    print(f"Using llvm-profdata: {llvm_profdata}", flush=True)

    work_dir = Path(tempfile.mkdtemp(prefix="ripgraph-pgo-"))
    try:
        prof_dir = work_dir / "profraw"
        train_dir = work_dir / "train-repo"
        inst_target_dir = work_dir / "inst-target"
        merged = work_dir / "merged.profdata"
        prof_dir.mkdir(parents=True, exist_ok=True)
        train_dir.mkdir(parents=True, exist_ok=True)

        # 1. Build instrumented binary on native target
        inst_env = with_rustflags(os.environ, f"-Cprofile-generate={prof_dir}")
        inst_env["CARGO_TARGET_DIR"] = str(inst_target_dir)
        run(["cargo", "build", "--release", "--locked", "--target", args.target], cwd=repo_root, env=inst_env)

        exe_name = "ripgraph.exe" if "windows" in args.target else "ripgraph"
        inst_exe = inst_target_dir / args.target / "release" / exe_name
        if not inst_exe.is_file():
            raise FileNotFoundError(f"Instrumented binary not found at {inst_exe}")

        # 2. Train on self-contained corpus
        populate_training_corpus(repo_root, train_dir)
        train(inst_exe, train_dir, prof_dir)

        # 3. Merge raw profile data
        raw_files = sorted(prof_dir.glob("*.profraw"))
        if not raw_files:
            raise RuntimeError(f"No .profraw files generated in {prof_dir}")
        print(f"Merging {len(raw_files)} profraw files...", flush=True)
        run([llvm_profdata, "merge", "-o", merged, *raw_files])
        print(f"Merged profdata: {merged.stat().st_size:,} bytes", flush=True)

        # 4. Build final PGO-optimized release binary into standard target/<target>/release
        use_env = with_rustflags(os.environ, f"-Cprofile-use={merged}")
        if args.zigbuild_target:
            run(
                ["cargo", "zigbuild", "--release", "--locked", "--target", args.zigbuild_target],
                cwd=repo_root,
                env=use_env,
            )
        else:
            run(
                ["cargo", "build", "--release", "--locked", "--target", args.target],
                cwd=repo_root,
                env=use_env,
            )

        final_exe = repo_root / "target" / args.target / "release" / exe_name
        print(f"Final PGO binary: {final_exe} ({final_exe.stat().st_size:,} bytes)", flush=True)
    finally:
        if not args.keep_work:
            shutil.rmtree(work_dir, ignore_errors=True)


if __name__ == "__main__":
    main()
