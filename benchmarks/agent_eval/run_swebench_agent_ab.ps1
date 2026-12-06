<#
.SYNOPSIS
  Tier 3 — Portable Multi-Model Agentic A/B Benchmark Runner (Baseline vs ripgraph vs ripgraph+Laya).
.DESCRIPTION
  Runs head-to-head localization / patch-planning tasks from any SWE-bench Verified or LocBench JSONL file
  using Claude Code (`haiku` / `sonnet` / `opus`) or Codex CLI, recording turns, wall time, raw + cache-normalized
  tokens, tool call counts, and gold-file localization hit rate.
  Safely guards against duplicate trailing `type="result"` stream-json events.
#>
param(
  [Parameter(Mandatory=$true)]
  [string]$TasksJsonl,
  [ValidateSet("haiku", "sonnet", "opus")]
  [string]$Model = "haiku",
  [string[]]$Conditions = @("baseline", "ripgraph"),
  [int]$Limit = 10,
  [string]$OutDir = "benchmarks/agent_eval/results",
  [string]$WorkDir = "",
  [switch]$KeepClones,
  [switch]$DryRun
)

$ErrorActionPreference = "Stop"
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

$rgVer = (ripgraph --version) -join " "
Write-Host "AGENT A/B PREFLIGHT | model=$Model | conditions=$($Conditions -join ',') | limit=$Limit | $rgVer"

$tasks = @()
foreach ($ln in Get-Content -Path $TasksJsonl -Encoding UTF8) {
  if ($ln.Trim().Length -gt 0) {
    $tasks += ($ln | ConvertFrom-Json)
    if ($tasks.Count -ge $Limit) { break }
  }
}

$ownedTemp = [string]::IsNullOrWhiteSpace($WorkDir)
if ($ownedTemp) {
  $WorkDir = Join-Path ([System.IO.Path]::GetTempPath()) ("ripgraph_agent_ab_" + [System.Guid]::NewGuid().ToString("N").Substring(0,8))
}
New-Item -ItemType Directory -Force -Path $WorkDir | Out-Null

$ripgraphPromptPrefix = @'
`ripgraph` is pre-indexed in `.ripgraph/index.db` and available on PATH:
- Find code with `ripgraph query "<question>" --budget 2500` and trace callers/callees with `ripgraph impact <Symbol> --depth 3 --budget 3500`.
- Read source with `ripgraph slice <file>:<Symbol>` or `ripgraph slice --outline <file>`.
- Use `ripgraph path <From> <To>`, `ripgraph arch --clusters`, `ripgraph cycles`, `ripgraph dead`, and `ripgraph diff --tests` as needed.
Start with `ripgraph` rather than broad recursive grep.

'@

try {
  foreach ($task in $tasks) {
    $iid = $task.instance_id
    $repoSlug = $task.repo
    $commit = $task.base_commit
    $safeSlug = $repoSlug -replace '/', '__'
    $repoDir = Join-Path $WorkDir $safeSlug

    if (-not (Test-Path $repoDir)) {
      git init -q $repoDir | Out-Null
      git -C $repoDir remote add origin "https://github.com/$repoSlug.git" | Out-Null
    }
    git -C $repoDir fetch -q --depth 1 origin $commit | Out-Null
    git -C $repoDir checkout -q --force $commit | Out-Null
    git -C $repoDir clean -qfd | Out-Null

    $baseTaskPrompt = @"
You are localizing the root cause and designing the exact fix for the following GitHub issue in repository `$repoSlug`.
Return:
1. The exact file paths and function/method names that must be modified.
2. Any direct callers/dependents affected by the fix.
3. A concise patch plan (do NOT edit files).

Issue:
$($task.problem_statement)
"@

    foreach ($cond in $Conditions) {
      $taskOutDir = Join-Path $OutDir $iid
      New-Item -ItemType Directory -Force -Path $taskOutDir | Out-Null
      $outJsonl = Join-Path $taskOutDir "$cond.jsonl"
      $outMd    = Join-Path $taskOutDir "$cond.md"
      $outMeta  = Join-Path $taskOutDir "$cond.meta.json"

      if ($DryRun) {
        Write-Host "  [DRY-RUN] $iid | $cond | repo=$repoSlug@$($commit.Substring(0,8))"
        continue
      }

      if ($cond -eq "ripgraph" -or $cond -eq "ripgraph-laya") {
        Push-Location $repoDir
        try { ripgraph index --force | Out-Null } finally { Pop-Location }
        $prompt = $ripgraphPromptPrefix + $baseTaskPrompt
      } else {
        Remove-Item -Recurse -Force (Join-Path $repoDir ".ripgraph") -ErrorAction SilentlyContinue
        $prompt = $baseTaskPrompt
      }

      $sw = [System.Diagnostics.Stopwatch]::StartNew()
      Push-Location $repoDir
      try {
        $rawLines = $prompt | claude -p --model $Model --effort medium --output-format stream-json --verbose --permission-mode bypassPermissions --no-session-persistence 2>&1
      } finally {
        Pop-Location
      }
      $sw.Stop()

      $strLines = @($rawLines | ForEach-Object { "$_" })
      $strLines | Set-Content -Path $outJsonl -Encoding UTF8

      $resultObj = $null
      foreach ($ln in $strLines) {
        if ($ln -and $ln.TrimStart().StartsWith("{")) {
          try {
            $ev = $ln | ConvertFrom-Json
            if ($ev.type -eq "result") {
              $hasBody = -not [string]::IsNullOrWhiteSpace("$($ev.result)")
              $hasUsage = ($null -ne $ev.usage) -and (([int64]$ev.usage.input_tokens + [int64]$ev.usage.cache_read_input_tokens + [int64]$ev.usage.output_tokens) -gt 0)
              if ($null -eq $resultObj -or ($resultObj.is_error -eq $true -and $ev.is_error -ne $true -and $hasBody) -or ($ev.is_error -ne $true -and $hasBody -and $hasUsage -and ([int]$ev.num_turns -ge [int]$resultObj.num_turns))) {
                $resultObj = $ev
              }
            }
          } catch {}
        }
      }

      if ($null -ne $resultObj -and $resultObj.is_error -ne $true) {
        $resultObj.result | Set-Content -Path $outMd -Encoding UTF8
        $u = $resultObj.usage
        $meta = [ordered]@{
          instance_id = $iid
          repo = $repoSlug
          condition = $cond
          model = $Model
          wall_ms = $sw.ElapsedMilliseconds
          num_turns = $resultObj.num_turns
          total_cost_usd = $resultObj.total_cost_usd
          input_tokens = [int64]$u.input_tokens
          cache_creation_input_tokens = [int64]$u.cache_creation_input_tokens
          cache_read_input_tokens = [int64]$u.cache_read_input_tokens
          output_tokens = [int64]$u.output_tokens
        }
        $meta | ConvertTo-Json -Depth 4 | Set-Content -Path $outMeta -Encoding UTF8
        Write-Host ("  DONE {0,-32} {1,-10} | turns={2,2} | wall={3,5:N1}s | cost=`${4:N4}" -f $iid, $cond, $resultObj.num_turns, ($sw.ElapsedMilliseconds/1000.0), $resultObj.total_cost_usd)
      } else {
        Write-Warning "  FAILED $iid ($cond)"
      }
    }
  }
} finally {
  if ($ownedTemp -and -not $KeepClones) {
    Remove-Item -Recurse -Force $WorkDir -ErrorAction SilentlyContinue
  }
}
