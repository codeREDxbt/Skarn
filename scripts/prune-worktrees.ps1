[CmdletBinding()]
param(
  [switch]$Apply
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

Write-Host '=== git worktree list --porcelain ==='
$porcelainLines = @(& git worktree list --porcelain)
if ($LASTEXITCODE -ne 0) {
  throw "git worktree list --porcelain failed with exit code $LASTEXITCODE"
}
$porcelainLines | ForEach-Object { Write-Host $_ }

$prunable = @()
$currentPath = $null
$currentReason = $null
foreach ($line in $porcelainLines) {
  if ($line -like 'worktree *') {
    if ($currentPath -and $currentReason) {
      $prunable += [pscustomobject]@{ Path = $currentPath; Reason = $currentReason }
    }
    $currentPath = $line.Substring('worktree '.Length)
    $currentReason = $null
  } elseif ($line -like 'prunable *') {
    $currentReason = $line.Substring('prunable '.Length)
  } elseif ($line -eq 'prunable') {
    $currentReason = 'prunable'
  }
}
if ($currentPath -and $currentReason) {
  $prunable += [pscustomobject]@{ Path = $currentPath; Reason = $currentReason }
}

Write-Host ''
Write-Host '=== Prunable worktrees ==='
if ($prunable.Count -eq 0) {
  Write-Host 'None.'
} else {
  foreach ($entry in $prunable) {
    Write-Host "  - $($entry.Path) ($($entry.Reason))"
  }
}

Write-Host ''
Write-Host '=== Non-main local branches merged into origin/main ==='
$mergedRaw = @(& git branch --merged origin/main --format='%(refname:short)')
if ($LASTEXITCODE -ne 0) {
  throw "git branch --merged origin/main failed with exit code $LASTEXITCODE"
}
$mergedBranches = @($mergedRaw | ForEach-Object { $_.Trim() } | Where-Object { $_ -and $_ -ne 'main' })
if ($mergedBranches.Count -eq 0) {
  Write-Host 'None.'
} else {
  foreach ($branch in $mergedBranches) {
    Write-Host "  - $branch"
  }
  Write-Host '(Informational only; this script never deletes branches.)'
}

Write-Host ''
if (-not $Apply) {
  Write-Host '=== Dry run (-Apply not set) ==='
  $dryRunOutput = @(& git worktree prune --dry-run -v)
  if ($LASTEXITCODE -ne 0) {
    throw "git worktree prune --dry-run -v failed with exit code $LASTEXITCODE"
  }
  if ($dryRunOutput.Count -eq 0) {
    Write-Host 'No worktree metadata would be pruned by -Apply.'
  } else {
    Write-Host 'Running with -Apply would execute `git worktree prune -v`:'
    $dryRunOutput | ForEach-Object { Write-Host "  $_" }
  }
} else {
  Write-Host '=== Applying: git worktree prune -v ==='
  & git worktree prune -v
  if ($LASTEXITCODE -ne 0) {
    throw "git worktree prune -v failed with exit code $LASTEXITCODE"
  }
}
