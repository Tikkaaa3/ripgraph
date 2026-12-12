# Windows regression harness

Run these commands from the repository root in PowerShell with Git, Rust and
64-bit CPython 3.11 or newer. Python uses only its standard library. The
harness clones each local repository at HEAD into a temporary directory.
Uncommitted edits and existing indexes stay in the source checkout. Give
each run a new output directory under the ignored `bench/` tree. Outputs
include source snippets, machine paths and database copies. Keep them local.

## Capture and compare

The original discovery run used v0.14.1 at `ebe5cfe`. Keep that evidence
separate from the corrected reference. Save the reference executable before
building a candidate. The three corpus paths below are examples. Use distinct
directory names and keep the corpus revisions and history depth fixed.

```powershell
cargo build --release
New-Item -ItemType Directory -Force bench/perf | Out-Null
Copy-Item target/release/ripgraph.exe bench/perf/base.exe
$base = 'bench/perf/base.exe'
$new = 'target/release/ripgraph.exe'
$repos = @('../dify', '../tokio', '../prometheus')
python benchmarks/perf/golden.py $base bench/perf/golden @repos

# After building the candidate
python benchmarks/perf/golden.py $new bench/perf/reads @repos --against bench/perf/golden --shared
python benchmarks/perf/golden.py $new bench/perf/writes @repos --against bench/perf/golden
```

The survey builds three independent indexes per repo. Each manifest pins
the revision and command arguments, including a real caller and callee.
The first build saves both databases before any read commands populate
caches. The shared comparison runs against a copy of that snapshot and
checks bytes including IDs. Fresh comparisons remove symbol row IDs,
replace UI file IDs and link endpoints with paths, and retain array order,
cluster IDs, scores and multiplicity. Both comparisons substitute the
temporary root and normalize elapsed time and database size in their
respective commands. Inspect `differences.json` and the corresponding
`.raw` or `.golden` files. Differences return exit code 1, including
differences between runs of the baseline.

The UI case checks the exported HTML. Setup commands use dry runs, hooks
and Laya use status, and watch runs in the timing gate. Queries use the
structural classifier. Keep local model availability constant. Diff uses
the parent commit when available and HEAD on a single-commit clone.

Preserve floating-point operation order when optimizing a command. Work on
independent items in parallel and merge them in their original order.
Integer and exact `FixedSum` reductions can be regrouped. The comparison
does not round scores or sort away tied results.

## Replay edits

```powershell
python benchmarks/perf/replay.py $base bench/perf/replay --repo ../tokio --count 200
python benchmarks/perf/replay.py $new bench/perf/replay-index --repo ../tokio --count 200 --incremental-index
python benchmarks/perf/replay.py $new bench/perf/cases
```

The `--incremental-index` run compares non-forced indexing against a fresh build.
For binaries with stored resolver fingerprints, both runs compare the full fingerprints
and count preserved interfaces using their first 32 bytes. Older binaries use the
original conservative estimate. The independent graph comparison remains active.

Every run exercises the documentation and route thresholds, ambiguous
imported bases and transitive inheritance. With a repo it also walks
first-parent history, retaining the synced DB across checkouts. A separate
empty directory receives each fresh index. Both paths use the same
300-commit co-change window. The comparison covers file content, symbol
records, cross-file resolver inputs and the full directed edge multiset,
including weight, line and detail. Repeated definitions use their occurrence
within a file, qualified name and kind. It does not compare physical SQLite
layouts, caches or FTS postings. Inspect `replay.jsonl` for differences
and examples at each revision. A stale edge may affect multiple revisions.
Any mismatch returns exit code 1.

For E9, divide `unchanged_edges` by `previous_edges` across the replay.
The interface estimate is `preserved / edited` for content changes to
existing files. It compares ordered symbols with full signatures, file
flags, imports, cross-file bindings, field types, supertypes and Python
property sets. This is a proxy until the resolver supplies its interface
hash. Additions and deletions still participate in graph comparison.

## Performance gate and probes

```powershell
python benchmarks/perf/baseline.py $base bench/perf/timings @repos
python benchmarks/perf/gate.py $base $new ../dify bench/perf/ab --rounds 2 --idle 15
./benchmarks/perf/build-probes.ps1
python benchmarks/perf/experiments.py $base bench/perf-plan/probe-target/release ../dify bench/perf/experiments
python -m unittest discover -s benchmarks/perf
cargo test --all-targets -- --test-threads=1
```

Run timings alone on the same machine. The gate discards one warmup per
binary, then alternates A and B on separate clones. It checks full and
no-op index, no-op sync, reads, idle watch and one-file sync and index.
Use `--edit-file path/to/source` to target a known importer workload.
The default is the caller's file. Both edits append newlines, advance mtime
and verify one file was parsed. Watch settles for three seconds before the
idle window. `--idle 0` skips it for a smoke test.

Each `runs.jsonl` row records wall time, process CPU seconds, peak working
set, peak private commit, stderr and stage totals. Windows process counters
are sampled every 15 ms and at exit. CPU excludes Git subprocesses.
Use `baseline.json` for context. Compare binaries in the same session.
The gate alternates AB and BA order and reports every median increase in
`gate.json`. Missing samples fail the run. RSS is diagnostic.

The one-sided paired sign test asks how often B is slower, regardless of
the size of the difference. Equal values count as non-losses. To limit
false positives across commands, use a 5% family error budget divided by
the number of tested metrics (Bonferroni). With 126 metrics, 15 losses
out of 16 pairs have a one-sided probability of 17/65536, below 0.05/126.
Set `--max-pairs` before measuring. After the minimum `--rounds`, the gate
can stop once even losing every remaining pair could not trigger a failure.
A partial report with pending comparisons is inconclusive. The test assumes
independent pairs. Repeat under stable conditions if system load drifts.
Use a larger predeclared sample for small, inconsistent changes. A pass
alone cannot prove two binaries have equal performance.

The build script applies the diagnostic patch only to a disposable source
copy. Run it at the baseline revision after Cargo has generated a lockfile.
E1 discards prepared items on workers. Its per-phase nanoseconds sum
elapsed intervals across threads, while process CPU comes from Windows.
E4 compares plans and tied lookups using the bundled SQLite. E10 counts
duplicate content hashes. E11 hashes 20 fresh processes running clustered
architecture output. E12 alternates no-op syncs on separate indexes with
persistent WAL disabled and enabled on both databases. It checks sidecar
state after each run. Keep timing gates local. CI runs correctness tests
and verifies the five release targets without publishing artifacts.

## Allocator comparison (E2)

Use PowerShell 7 from the repository root with a local Step 2 release binary,
the Step 2 commit available in Git, and no allocator environment overrides.
For timing builds, match CI by setting
`$env:LIBSQLITE3_FLAGS = '-DSQLITE_DEFAULT_MEMSTATUS=0 -USQLITE_ENABLE_MEMORY_MANAGEMENT'`
before building the candidate. Keep the saved Step 2 reference unchanged.

```powershell
$dir = 'bench/perf-plan'
./benchmarks/perf/build-grid.ps1
python benchmarks/perf/grid.py $base $dir ../dify "$dir/grid"
python benchmarks/perf/grid.py $base $dir ../dify "$dir/grid-demand" --on-demand
```

The build script adds the allocator and SQLite configuration to a disposable
copy of Step 2, isolating them from the other Tier 0 changes. It builds v3,
v2, and v3 with Windows direct TLS. The runner discards one warmup per case,
then measures forced indexes in forward and reverse order. Each grid ranks
median wall time among configurations within 5% of that run's reference peak
private bytes. A null winner means none met the memory limit. The second grid
tests committing pages on demand, immediate or delayed purging, and routing
SQLite separately. The final gate compares the full CLI with Step 2.

The CLI uses the system allocator. The on-demand mimalloc variant met the
forced-index budget but increased peak private memory across smaller commands.
Keep the allocator hooks in `grid_runtime.rs` for reproducing that experiment.
Check the full command set before promoting a grid winner.
