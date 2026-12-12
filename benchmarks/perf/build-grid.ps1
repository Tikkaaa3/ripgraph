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
$deps = Get-Content Cargo.toml | Where-Object { $_ -match '^(libmimalloc-sys|mimalloc) =' }
if ($deps.Count -ne 2) { throw 'Expected both allocator dependencies' }
Set-Content "$source/Cargo.toml" $manifest.Replace('[dependencies]', "[dependencies]`n$($deps -join "`n")") -Encoding utf8
$main = Get-Content "$source/src/main.rs" -Raw
Set-Content "$source/src/main.rs" $main.Replace('fn main() -> Result<()> {', "mod runtime;`nfn main() -> Result<()> {`n    runtime::init();") -Encoding utf8
$runtime = Get-Content src/runtime.rs -Raw
$begin = $runtime.IndexOf('// The sys crate')
$end = $runtime.IndexOf('tree_sitter::set_allocator(')
if ($begin -lt 0 -or $end -le $begin -or !$runtime.Contains('let mut methods =')) { throw 'Update the allocator probe' }
# The grid owns the purge setting. In particular v2 uses its own defaults.
$runtime = $runtime.Remove($begin, $end - $begin)
$runtime = $runtime.Replace('let mut methods =', 'if std::env::var_os("RIPGRAPH_GRID_SYSTEM_SQLITE").is_some() { return; } let mut methods =')
Set-Content "$source/src/runtime.rs" $runtime -Encoding utf8
$env:LIBSQLITE3_FLAGS = '-DSQLITE_DEFAULT_MEMSTATUS=0 -USQLITE_ENABLE_MEMORY_MANAGEMENT'
foreach ($variant in 'v3','v2','win_direct_tls') {
    $features = @()
    if ($variant -ne 'v3') { $features = @('--features', "mimalloc/$variant") }
    cargo build --release --manifest-path "$source/Cargo.toml" --target-dir "$root/grid-target" @features
    if ($LASTEXITCODE) { throw "Could not build $variant" }
    Copy-Item "$root/grid-target/release/ripgraph.exe" "$root/step3-grid-$variant.exe"
}
