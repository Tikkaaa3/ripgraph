# Run from the repository root. Never apply experimental switches to the shipping CLI.
$ErrorActionPreference = 'Stop'
$source = "bench/perf-plan/probe-$([guid]::NewGuid().ToString('N'))"
$target = 'bench/perf-plan/probe-target'
New-Item -ItemType Directory -Path "$source/src/bin" -Force | Out-Null
Copy-Item -Path src,ui,build.rs,Cargo.toml,Cargo.lock,README.md -Destination $source -Recurse -Force
Copy-Item benchmarks/perf/sql_probe.rs "$source/src/bin/"
git apply --directory=$source benchmarks/perf/probes.patch
if ($LASTEXITCODE) { throw 'Probe patch no longer matches the engine' }
cargo build --release --locked --manifest-path "$source/Cargo.toml" --bins --target-dir $target
if ($LASTEXITCODE) { throw 'Probe build failed' }
