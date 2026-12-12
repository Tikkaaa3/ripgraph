# Run from the repository root after Cargo has generated Cargo.lock.
# Use the Step 2 engine to isolate allocator changes from the other Step 3 work.
$ErrorActionPreference = 'Stop'
$root = 'bench/perf-plan'
$id = [guid]::NewGuid().ToString('N')
$source = "$root/grid-$id"
New-Item -ItemType Directory -Force $root | Out-Null
git archive --format=zip --output="$source.zip" 00527932d31bdc357bda36e049f89795263a6fed src ui Cargo.toml README.md
if ($LASTEXITCODE) { throw 'Fetch the Step 2 commit before running the grid' }
Expand-Archive -LiteralPath "$source.zip" -DestinationPath $source
Copy-Item Cargo.lock $source
$manifest = Get-Content "$source/Cargo.toml" -Raw
$deps = @'
mimalloc = "0.1.52"
libmimalloc-sys = { version = "=0.1.49", features = ["extended"] }
'@
Set-Content "$source/Cargo.toml" $manifest.Replace('[dependencies]', "[dependencies]`n$($deps -join "`n")") -Encoding utf8
$main = Get-Content "$source/src/main.rs" -Raw
Set-Content "$source/src/main.rs" $main.Replace('fn main() -> Result<()> {', "mod runtime;`nfn main() -> Result<()> {`n    runtime::init();") -Encoding utf8
Copy-Item benchmarks/perf/grid_runtime.rs "$source/src/runtime.rs"
$env:LIBSQLITE3_FLAGS = '-DSQLITE_DEFAULT_MEMSTATUS=0 -USQLITE_ENABLE_MEMORY_MANAGEMENT'
foreach ($variant in 'v3','v2','win_direct_tls') {
    $features = @()
    if ($variant -ne 'v3') { $features = @('--features', "mimalloc/$variant") }
    cargo build --release --manifest-path "$source/Cargo.toml" --target-dir "$root/grid-target" @features
    if ($LASTEXITCODE) { throw "Could not build $variant" }
    Copy-Item "$root/grid-target/release/ripgraph.exe" "$root/step3-grid-$variant.exe"
}
