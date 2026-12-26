# One-line zero-toolchain installer for ripgraph (Windows PowerShell)
# Usage: irm https://raw.githubusercontent.com/Tikkaaa3/ripgraph/main/install.ps1 | iex
param(
    [switch]$WithLaya,
    [string]$InstallDir = "$env:LOCALAPPDATA\ripgraph\bin"
)

$ErrorActionPreference = "Stop"
$Repo = "Tikkaaa3/ripgraph"
$Asset = "ripgraph-windows-x64.zip"
$BaseUrl = "https://github.com/$Repo/releases/latest/download"
$Url = "$BaseUrl/$Asset"
$SumsUrl = "$BaseUrl/SHA256SUMS.txt"
$TmpDir = Join-Path $env:TEMP ("ripgraph-install-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $TmpDir | Out-Null

try {
    $ZipPath = Join-Path $TmpDir $Asset
    $SumsPath = Join-Path $TmpDir "SHA256SUMS.txt"
    Write-Host "[ripgraph] Downloading $Url ..."
    try {
        Invoke-WebRequest -Uri $Url -OutFile $ZipPath -UseBasicParsing
        try {
            Invoke-WebRequest -Uri $SumsUrl -OutFile $SumsPath -UseBasicParsing
            $MatchLine = Get-Content $SumsPath | Where-Object { $_ -match "\s+$([regex]::Escape($Asset))$" } | Select-Object -First 1
            if ($MatchLine) {
                $Expected = ($MatchLine -split '\s+')[0].Trim().ToUpperInvariant()
                $Actual = (Get-FileHash -Path $ZipPath -Algorithm SHA256).Hash.ToUpperInvariant()
                if ($Actual -ne $Expected) {
                    throw "SHA256 checksum mismatch for $Asset! expected=$Expected actual=$Actual"
                }
                Write-Host "[ripgraph] Verified SHA256 checksum ($Actual)."
            }
        } catch [System.Net.WebException] {
            Write-Host "[ripgraph] Warning: SHA256SUMS.txt unavailable; continuing without checksum verification."
        }

        New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
        Expand-Archive -LiteralPath $ZipPath -DestinationPath $TmpDir -Force
        Copy-Item -Path (Join-Path $TmpDir "ripgraph.exe") -Destination (Join-Path $InstallDir "ripgraph.exe") -Force
        $BinPath = Join-Path $InstallDir "ripgraph.exe"
        Write-Host "[ripgraph] Installed to $BinPath"

        $UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
        if ($UserPath -notlike "*$InstallDir*") {
            [Environment]::SetEnvironmentVariable("Path", "$UserPath;$InstallDir", "User")
            $env:Path = "$env:Path;$InstallDir"
            Write-Host "[ripgraph] Added $InstallDir to User PATH (restart shell if needed)."
        }
    } catch {
        if ($_.Exception.Message -like "*SHA256 checksum mismatch*") {
            throw
        }
        if (Get-Command cargo -ErrorAction SilentlyContinue) {
            Write-Host "[ripgraph] Prebuilt release unavailable; falling back to cargo install..."
            cargo install --locked ripgraph --force
            $BinPath = "ripgraph"
        } else {
            throw "Failed to download $Url and cargo is not installed."
        }
    }

    if ($WithLaya) {
        & $BinPath laya install
        & $BinPath laya start
    }

    Write-Host "[ripgraph] Ready! Inside any repo run: ripgraph install --agent claude,codex --hooks"
} finally {
    Remove-Item -Recurse -Force $TmpDir -ErrorAction SilentlyContinue
}
