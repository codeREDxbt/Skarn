<#
.SYNOPSIS
    Validates release metadata for the pure-Rust Skarn GPUI desktop application.

.DESCRIPTION
    Checks, without building anything:

      * [workspace.package].version in root Cargo.toml is numeric X.Y.Z;
      * apps/skarn-gpui/Cargo.toml inherits version.workspace = true and
        repository.workspace = true;
      * an optional -Tag vX.Y.Z matches the workspace version and is numeric;
      * CHANGELOG.md has a "## [<version>]" section (when -RequireChangelog or -Tag);
      * installer/skarn.iss defines RepoUrl matching Cargo.toml, sets
        AppVersion and VersionInfoVersion cleanly, packages skarn-gpui.exe as
        Skarn.exe, and contains no WebView2 bootstrapper logic;
      * crates/skarn-ai/src/updates.rs and apps/skarn-gpui/src/updates.rs derive
        their repository URL from CARGO_PKG_REPOSITORY;
      * every crate Cargo.toml under crates/ and apps/ inherits the workspace
        repository URL;
      * no retired apps/skarn-desktop/ directory remains.

.PARAMETER Tag
    The release tag to validate (e.g. v0.1.0).

.PARAMETER RequireChangelog
    Require a CHANGELOG.md section for the current version even when no tag is
    supplied.

.PARAMETER RepoRoot
    Repository root. Defaults to the parent directory of this script.

.NOTES
    PowerShell 5.1 compatible.
#>
[CmdletBinding()]
param(
    [string]$Tag = '',
    [switch]$RequireChangelog,
    [string]$RepoRoot = ''
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 2.0

if ([string]::IsNullOrWhiteSpace($RepoRoot)) {
    $RepoRoot = Split-Path -Parent $PSScriptRoot
}
if (-not (Test-Path -LiteralPath $RepoRoot)) {
    Write-Host "FAIL repository root not found: $RepoRoot" -ForegroundColor Red
    exit 1
}
$RepoRoot = (Resolve-Path -LiteralPath $RepoRoot).Path

$failures = New-Object System.Collections.Generic.List[string]

function Add-Pass {
    param([string]$Message)
    Write-Host "[ok]   $Message" -ForegroundColor Green
}

function Add-Fail {
    param([string]$Message)
    $script:failures.Add($Message)
    Write-Host "[FAIL] $Message" -ForegroundColor Red
}

function Normalize-RepositoryUrl {
    param([string]$Url)

    if ([string]::IsNullOrWhiteSpace($Url)) {
        return ''
    }
    $normalized = $Url.Trim()
    $normalized = $normalized -replace '\.git$', ''
    $normalized = $normalized.TrimEnd('/')
    return $normalized.ToLowerInvariant()
}

# --- Versions -----------------------------------------------------------

$cargoVersion = ''
try {
    $cargoVersion = (& (Join-Path $RepoRoot 'installer\read-version.ps1') | Out-String).Trim()
}
catch {
    Add-Fail "installer/read-version.ps1 failed: $($_.Exception.Message)"
}
if (-not $cargoVersion) {
    Add-Fail 'could not read [workspace.package].version from Cargo.toml'
}
elseif ($cargoVersion -notmatch '^\d+\.\d+\.\d+$') {
    Add-Fail "Cargo.toml [workspace.package].version '$cargoVersion' is not numeric X.Y.Z"
}
else {
    Add-Pass "Cargo.toml [workspace.package].version is $cargoVersion"
}

$gpuiManifestPath = Join-Path $RepoRoot 'apps\skarn-gpui\Cargo.toml'
if (-not (Test-Path -LiteralPath $gpuiManifestPath -PathType Leaf)) {
    Add-Fail 'apps/skarn-gpui/Cargo.toml is missing'
}
else {
    $gpuiText = Get-Content -LiteralPath $gpuiManifestPath -Raw
    if ($gpuiText -match '(?m)^\s*version\.workspace\s*=\s*true\s*$') {
        Add-Pass 'apps/skarn-gpui/Cargo.toml inherits version.workspace = true'
    }
    else {
        Add-Fail 'apps/skarn-gpui/Cargo.toml must use version.workspace = true'
    }
    if ($gpuiText -match '(?m)^\s*repository\.workspace\s*=\s*true\s*$') {
        Add-Pass 'apps/skarn-gpui/Cargo.toml inherits repository.workspace = true'
    }
    else {
        Add-Fail 'apps/skarn-gpui/Cargo.toml must use repository.workspace = true'
    }
}

$releaseVersion = $cargoVersion
if (-not [string]::IsNullOrWhiteSpace($Tag)) {
    $tagVersion = $Tag.Trim() -replace '^v', ''
    if ($tagVersion -notmatch '^\d+\.\d+\.\d+$') {
        Add-Fail "tag '$Tag' is not numeric vX.Y.Z (Inno Setup's AppVersion must be numeric)"
    }
    elseif ($cargoVersion -and $tagVersion -ne $cargoVersion) {
        Add-Fail "tag '$Tag' is v$tagVersion but Cargo.toml is $cargoVersion"
    }
    else {
        Add-Pass "tag $Tag matches the workspace version"
    }
    $releaseVersion = $tagVersion
}

if ($RequireChangelog -or -not [string]::IsNullOrWhiteSpace($Tag)) {
    $changelogPath = Join-Path $RepoRoot 'CHANGELOG.md'
    if (-not (Test-Path -LiteralPath $changelogPath -PathType Leaf)) {
        Add-Fail 'CHANGELOG.md is missing'
    }
    else {
        $changelog = Get-Content -LiteralPath $changelogPath -Raw
        $heading = '(?m)^##\s*\[' + [regex]::Escape($releaseVersion) + '\]'
        if ($changelog -match $heading) {
            Add-Pass "CHANGELOG.md has a '## [$releaseVersion]' section"
        }
        else {
            Add-Fail "CHANGELOG.md has no '## [$releaseVersion]' section"
        }
    }
}

# --- Repository slug ----------------------------------------------------

$cargoTomlPath = Join-Path $RepoRoot 'Cargo.toml'
$cargoRepo = ''
if (Test-Path -LiteralPath $cargoTomlPath -PathType Leaf) {
    $cargoText = Get-Content -LiteralPath $cargoTomlPath -Raw
    if ($cargoText -match '(?m)^\s*repository\s*=\s*"(?<url>[^"]+)"\s*$') {
        $cargoRepo = $Matches['url']
    }
}
if (-not $cargoRepo) {
    Add-Fail 'Cargo.toml has no [workspace.package] repository URL'
}

$issPath = Join-Path $RepoRoot 'installer\skarn.iss'
$issRepo = ''
if (Test-Path -LiteralPath $issPath -PathType Leaf) {
    $issText = Get-Content -LiteralPath $issPath -Raw
    if ($issText -match '#define\s+RepoUrl\s+"(?<url>[^"]+)"') {
        $issRepo = $Matches['url']
    }
    if ($issText -match 'AppVersion=\{#MyAppVersion\}' -and $issText -match 'VersionInfoVersion=\{#MyAppVersion\}\.0') {
        Add-Pass 'installer/skarn.iss sets AppVersion and VersionInfoVersion from MyAppVersion'
    }
    else {
        Add-Fail 'installer/skarn.iss must set AppVersion={#MyAppVersion} and VersionInfoVersion={#MyAppVersion}.0'
    }
    if ($issText -match 'skarn-gpui\.exe' -and $issText -match 'DestName:\s*"Skarn\.exe"') {
        Add-Pass 'installer/skarn.iss packages skarn-gpui.exe as Skarn.exe'
    }
    else {
        Add-Fail 'installer/skarn.iss must package skarn-gpui.exe as DestName: "Skarn.exe"'
    }
    if ($issText -match 'MicrosoftEdgeWebview2Setup\.exe|WebView2Available|InstallWebView2') {
        Add-Fail 'installer/skarn.iss must not include WebView2 bootstrapper logic'
    }
    else {
        Add-Pass 'installer/skarn.iss is free of WebView2 bootstrapper logic'
    }
}
else {
    Add-Fail 'installer/skarn.iss is missing'
}
if (-not $issRepo) {
    Add-Fail 'installer/skarn.iss has no #define RepoUrl'
}

$mkdocsPath = Join-Path $RepoRoot 'docs\mkdocs.yml'
$mkdocsRepo = ''
if (Test-Path -LiteralPath $mkdocsPath -PathType Leaf) {
    $mkdocsText = Get-Content -LiteralPath $mkdocsPath -Raw
    if ($mkdocsText -match '(?m)^\s*repo_url:\s*(?<url>\S+)\s*$') {
        $mkdocsRepo = $Matches['url'].Trim('"').Trim("'")
    }
    if (-not $mkdocsRepo) {
        Add-Fail 'docs/mkdocs.yml has no repo_url'
    }
}

$normalized = @{}
foreach ($pair in @(
        @{ Name = 'Cargo.toml'; Url = $cargoRepo },
        @{ Name = 'installer/skarn.iss'; Url = $issRepo },
        @{ Name = 'docs/mkdocs.yml'; Url = $mkdocsRepo })) {
    if ([string]::IsNullOrWhiteSpace($pair.Url)) {
        continue
    }
    $normalized[$pair.Name] = Normalize-RepositoryUrl -Url $pair.Url
}

$canonical = ''
if ($normalized.ContainsKey('Cargo.toml')) {
    $canonical = $normalized['Cargo.toml']
}

if ($canonical) {
    if ($canonical -notmatch '^https://github\.com/[^/]+/[^/]+$') {
        Add-Fail "Cargo.toml repository '$cargoRepo' is not a canonical https://github.com/<owner>/<repo> URL"
    }
    if ($canonical -match 'example|your[-_]|changeme|placeholder|todo') {
        Add-Fail "Cargo.toml repository '$cargoRepo' still looks like a placeholder"
    }

    $mismatched = @()
    foreach ($name in $normalized.Keys) {
        if ($normalized[$name] -ne $canonical) {
            $mismatched += "$name ($($normalized[$name]))"
        }
    }
    if ($mismatched.Count -eq 0) {
        Add-Pass "repository slug agrees across Cargo.toml and installer ($canonical)"
    }
    else {
        Add-Fail "repository slug mismatch: expected $canonical; found $($mismatched -join ', ')"
    }
}

# --- Update-check single-source derivation ------------------------------

$updatesPath = Join-Path $RepoRoot 'crates\skarn-ai\src\updates.rs'
if (Test-Path -LiteralPath $updatesPath -PathType Leaf) {
    $updatesText = Get-Content -LiteralPath $updatesPath -Raw
    if ($updatesText -match 'env!\("CARGO_PKG_REPOSITORY"\)') {
        Add-Pass 'crates/skarn-ai update check derives its slug from CARGO_PKG_REPOSITORY'
    }
    else {
        Add-Fail 'crates/skarn-ai/src/updates.rs hard-codes the repository; use env!("CARGO_PKG_REPOSITORY")'
    }
}

$gpuiUpdatesPath = Join-Path $RepoRoot 'apps\skarn-gpui\src\updates.rs'
if (Test-Path -LiteralPath $gpuiUpdatesPath -PathType Leaf) {
    $gpuiUpdatesText = Get-Content -LiteralPath $gpuiUpdatesPath -Raw
    if ($gpuiUpdatesText -match 'env!\("CARGO_PKG_REPOSITORY"\)') {
        Add-Pass 'apps/skarn-gpui update check derives its slug from CARGO_PKG_REPOSITORY'
    }
    else {
        Add-Fail 'apps/skarn-gpui/src/updates.rs must derive REPOSITORY_URL from env!("CARGO_PKG_REPOSITORY")'
    }
}
else {
    Add-Fail 'apps/skarn-gpui/src/updates.rs is missing'
}

$aboutRustPath = Join-Path $RepoRoot 'crates\skarn-ui\src\dialogs\about.rs'
if (Test-Path -LiteralPath $aboutRustPath -PathType Leaf) {
    $aboutRustText = Get-Content -LiteralPath $aboutRustPath -Raw
    if ($aboutRustText -match 'env!\("CARGO_PKG_REPOSITORY"\)') {
        Add-Pass 'crates/skarn-ui About dialog derives its repo URL from CARGO_PKG_REPOSITORY'
    }
    else {
        Add-Fail 'crates/skarn-ui/src/dialogs/about.rs hard-codes the repository URL'
    }
}

# --- Workspace repository inheritance -----------------------------------

$crateManifests = @(Get-ChildItem -LiteralPath (Join-Path $RepoRoot 'crates') -Filter 'Cargo.toml' -Recurse -ErrorAction SilentlyContinue)
$crateManifests += @(Get-ChildItem -LiteralPath (Join-Path $RepoRoot 'apps') -Filter 'Cargo.toml' -Recurse -ErrorAction SilentlyContinue)
$literalRepoManifests = @()
foreach ($manifest in $crateManifests) {
    $text = Get-Content -LiteralPath $manifest.FullName -Raw
    if ($text -match '(?m)^\s*repository\s*=\s*"') {
        $literalRepoManifests += $manifest.FullName.Substring($RepoRoot.Length).TrimStart('\')
    }
}
if ($crateManifests.Count -eq 0) {
    Add-Fail 'no crate Cargo.toml files found under crates/ or apps/'
}
elseif ($literalRepoManifests.Count -eq 0) {
    Add-Pass "crate manifests inherit the workspace repository ($($crateManifests.Count) checked)"
}
else {
    Add-Fail "crate manifests hard-code repository; use 'repository.workspace = true': $($literalRepoManifests -join ', ')"
}

# --- Retired Tauri desktop check ----------------------------------------

$retiredDesktopDir = Join-Path $RepoRoot 'apps\skarn-desktop'
if (Test-Path -LiteralPath $retiredDesktopDir) {
    Add-Fail 'retired apps/skarn-desktop directory still exists'
}
else {
    Add-Pass 'apps/skarn-desktop is fully retired'
}

# --- Summary ------------------------------------------------------------

Write-Host ''
if ($failures.Count -gt 0) {
    Write-Host "Release metadata has $($failures.Count) problem(s):" -ForegroundColor Red
    foreach ($failure in $failures) {
        Write-Host "  - $failure" -ForegroundColor Red
    }
    exit 1
}

Write-Host "Release metadata is consistent (version $cargoVersion, repository $canonical)." -ForegroundColor Green
exit 0
