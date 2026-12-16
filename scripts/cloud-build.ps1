<#
.SYNOPSIS
    Triggers an on-demand Windows preview build on GitHub Actions, waits for
    completion, downloads the artifact, and verifies its SHA-256 checksum.

.PARAMETER Target
    Preview artifact to build: 'skarn-desktop' (default), 'skarn-gpui', or 'installer'.

.PARAMETER Profile
    Cargo build profile: 'release' (default) or 'fast-dev'.

.PARAMETER Ref
    Git branch/ref to build on GitHub. Defaults to the current git branch.

.PARAMETER OutDir
    Destination directory for the downloaded preview binary and .sha256 file.
    Defaults to "$env:TEMP\skarn-cloud-preview".

.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts\cloud-build.ps1

.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts\cloud-build.ps1 -Target installer -Profile release

.NOTES
    PowerShell 5.1 compatible.
#>
[CmdletBinding()]
param(
    [ValidateSet('skarn-desktop', 'skarn-gpui', 'installer')]
    [string]$Target = 'skarn-desktop',

    [ValidateSet('release', 'fast-dev')]
    [string]$Profile = 'release',

    [string]$Ref = '',

    [string]$OutDir = ''
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 2.0

if (-not (Get-Command gh -ErrorAction SilentlyContinue)) {
    throw 'GitHub CLI (`gh`) is required on PATH.'
}
if (-not (Get-Command git -ErrorAction SilentlyContinue)) {
    throw 'git is required on PATH.'
}

& gh auth status | Out-Null
if ($LASTEXITCODE -ne 0) {
    throw 'GitHub CLI is not authenticated. Run `gh auth login` first.'
}

$repoRoot = (& git rev-parse --show-toplevel | Out-String).Trim()
if ($LASTEXITCODE -ne 0 -or [string]::IsNullOrWhiteSpace($repoRoot)) {
    throw 'Current directory is not inside a git repository.'
}

if ([string]::IsNullOrWhiteSpace($Ref)) {
    $Ref = (& git -C $repoRoot rev-parse --abbrev-ref HEAD | Out-String).Trim()
    if ($LASTEXITCODE -ne 0 -or $Ref -eq 'HEAD' -or [string]::IsNullOrWhiteSpace($Ref)) {
        throw 'Cannot infer branch from detached HEAD; pass -Ref explicitly.'
    }
}

if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = Join-Path $env:TEMP 'skarn-cloud-preview'
}

# Verify local branch push status against origin/<Ref>.
$localSha = (& git -C $repoRoot rev-parse HEAD | Out-String).Trim()
$remoteLine = (& git -C $repoRoot ls-remote --heads origin $Ref | Out-String).Trim()
if ([string]::IsNullOrWhiteSpace($remoteLine)) {
    throw "Branch '$Ref' does not exist on origin. Push it first with: git push -u origin $Ref"
}
$remoteSha = ($remoteLine -split '\s+')[0]
if ($remoteSha -ne $localSha) {
    Write-Warning "Local HEAD ($localSha) does not match origin/$Ref ($remoteSha). Unpushed commits will NOT be included in the cloud build."
}

$dirty = (& git -C $repoRoot status --porcelain | Out-String).Trim()
if (-not [string]::IsNullOrWhiteSpace($dirty)) {
    Write-Warning 'Working tree has uncommitted changes; GitHub Actions will build only what is pushed to origin.'
}

# Snapshot existing workflow_dispatch runs so we can identify the newly created run ID cleanly.
$ErrorActionPreference = 'Continue'
$beforeRaw = (& gh run list --workflow build-preview.yml --branch $Ref --event workflow_dispatch --limit 10 --json databaseId 2>&1 | Out-String)
$beforeExit = $LASTEXITCODE
$ErrorActionPreference = 'Stop'
if ($beforeExit -ne 0) {
    $msg = $beforeRaw.Trim()
    if ($msg -match 'not found on the default branch') {
        throw "build-preview.yml is not on the repository's default branch yet. GitHub Actions requires workflow_dispatch workflows to exist on the default branch before they can be dispatched (even with --ref '$Ref'). Merge/push .github/workflows/build-preview.yml to the default branch first."
    }
    throw "Failed to query existing build-preview.yml runs via gh: $msg"
}
$beforeIds = @{}
$beforeTrimmed = $beforeRaw.Trim()
if (-not [string]::IsNullOrWhiteSpace($beforeTrimmed)) {
    $beforeParsed = ConvertFrom-Json -InputObject $beforeTrimmed
    foreach ($item in @($beforeParsed)) {
        if ($null -ne $item -and $item -is [System.Management.Automation.PSCustomObject] -and $null -ne $item.PSObject.Properties['databaseId']) {
            $beforeIds[[string]$item.databaseId] = $true
        }
    }
}

Write-Host "Triggering build-preview.yml on ref '$Ref' (target=$Target, profile=$Profile)..." -ForegroundColor Cyan
& gh workflow run build-preview.yml --ref $Ref -f "target=$Target" -f "profile=$Profile"
if ($LASTEXITCODE -ne 0) {
    throw "gh workflow run failed with exit code $LASTEXITCODE"
}

$runId = $null
for ($attempt = 1; $attempt -le 20; $attempt++) {
    Start-Sleep -Seconds 3
    $afterRaw = (& gh run list --workflow build-preview.yml --branch $Ref --event workflow_dispatch --limit 10 --json databaseId,url | Out-String).Trim()
    if ($LASTEXITCODE -ne 0 -or [string]::IsNullOrWhiteSpace($afterRaw)) { continue }
    $after = ConvertFrom-Json -InputObject $afterRaw
    foreach ($item in @($after)) {
        if ($null -eq $item -or -not ($item -is [System.Management.Automation.PSCustomObject]) -or $null -eq $item.PSObject.Properties['databaseId']) {
            continue
        }
        $idStr = [string]$item.databaseId
        if (-not $beforeIds.ContainsKey($idStr)) {
            $runId = $idStr
            $runUrl = [string]$item.url
            break
        }
    }
    if ($runId) { break }
}

if (-not $runId) {
    throw 'Timed out waiting for GitHub Actions to register the new build-preview.yml run.'
}

Write-Host "Watching run $runId ($runUrl)..." -ForegroundColor Cyan
& gh run watch $runId --compact --exit-status
if ($LASTEXITCODE -ne 0) {
    throw "Cloud preview build failed (run $runId): $runUrl"
}

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
Get-ChildItem -LiteralPath $OutDir -Filter '*.exe' -File -ErrorAction SilentlyContinue | Remove-Item -Force
Get-ChildItem -LiteralPath $OutDir -Filter '*.sha256' -File -ErrorAction SilentlyContinue | Remove-Item -Force

Write-Host "Downloading artifact 'skarn-preview-windows' into $OutDir..." -ForegroundColor Cyan
& gh run download $runId --name skarn-preview-windows --dir $OutDir
if ($LASTEXITCODE -ne 0) {
    throw "gh run download failed for run $runId with exit code $LASTEXITCODE"
}

$shaFiles = @(Get-ChildItem -LiteralPath $OutDir -Filter '*.sha256' -File)
if ($shaFiles.Count -ne 1) {
    throw "Expected exactly 1 .sha256 file in $OutDir, found $($shaFiles.Count)."
}

$shaContent = (Get-Content -LiteralPath $shaFiles[0].FullName -Raw).Trim()
if ($shaContent -notmatch '^(?<hash>[0-9a-fA-F]{64})\s+(?<file>.+)$') {
    throw "Unexpected .sha256 format in $($shaFiles[0].FullName): '$shaContent'"
}
$expectedHash = $Matches['hash'].ToLowerInvariant()
$exeName = $Matches['file'].Trim()
$exePath = Join-Path $OutDir $exeName
if (-not (Test-Path -LiteralPath $exePath -PathType Leaf)) {
    throw "Expected preview binary not found at $exePath"
}

$actualHash = (Get-FileHash -LiteralPath $exePath -Algorithm SHA256).Hash.ToLowerInvariant()
if ($actualHash -ne $expectedHash) {
    throw "SHA-256 verification FAILED for $exePath (expected $expectedHash, got $actualHash)."
}

$sizeMb = [math]::Round((Get-Item -LiteralPath $exePath).Length / 1MB, 2)
Write-Host ''
Write-Host "Preview build verified ($sizeMb MB, sha256 $actualHash)" -ForegroundColor Green
Write-Host "Ready to launch: $exePath" -ForegroundColor Green
