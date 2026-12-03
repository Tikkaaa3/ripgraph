# One-line zero-toolchain installer for ripgraph (Windows PowerShell)
# Usage: irm https://raw.githubusercontent.com/Tikkaaa3/ripgraph/main/install.ps1 | iex
param(
    [switch]$WithLaya,
    [string]$InstallDir = "$env:LOCALAPPDATA\ripgraph\bin"
)

$ErrorActionPreference = "Stop"
$Repo = "Tikkaaa3/ripgraph"
$Asset = "ripgraph-windows-x64.zip"
$Url = "https://github.com/$Repo/releases/latest/download/$Asset"
$TmpDir = Join-Path $env:TEMP ("ripgraph-install-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $TmpDir | Out-Null

try {
    $ZipPath = Join-Path $TmpDir $Asset
    Write-Host "[ripgraph] Downloading $Url ..."
    try {
        Invoke-WebRequest -Uri $Url -OutFile $ZipPath -UseBasicParsing
        New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
        Expand-Archive -Path $ZipPath -DestinationPath $TmpDir -Force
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
        if (Get-Command cargo -ErrorAction SilentlyContinue) {
            Write-Host "[ripgraph] Prebuilt release unavailable; falling back to cargo install..."
            cargo install --git "https://github.com/$Repo.git" --force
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
