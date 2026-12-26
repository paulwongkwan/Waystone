[CmdletBinding()]
param(
    [string]$Version,
    [switch]$BumpBeta,
    [switch]$DryRun,
    [switch]$SkipChecks,
    [switch]$NoWatch
)

$ErrorActionPreference = "Stop"
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Set-Location $RepoRoot

$versionRsPath = Join-Path $RepoRoot "crates/waystone-core/src/lib.rs"
$versionRsRaw = [System.IO.File]::ReadAllText($versionRsPath)
if ($versionRsRaw -notmatch 'pub const WAYSTONE_RELEASE_VERSION: &str = "([^"]+)";') {
    throw "Could not find WAYSTONE_RELEASE_VERSION in $versionRsPath"
}
$currentVersion = $Matches[1]

if ([string]::IsNullOrWhiteSpace($Version)) {
    if ($currentVersion -match '^(\d+\.\d+\.\d+-beta\.)(\d+)$') {
        $nextNum = [int]$Matches[2] + 1
        $Version = "$($Matches[1])$nextNum"
    } else {
        throw "CURRENT_RELEASE_VERSION '$currentVersion' is not a beta.N version; pass -Version explicitly."
    }
} elseif ($BumpBeta) {
    if ($Version -match '^(\d+\.\d+\.\d+-beta\.)(\d+)$') {
        $nextNum = [int]$Matches[2] + 1
        $Version = "$($Matches[1])$nextNum"
    } else {
        throw "-BumpBeta requires a beta.N version, got '$Version'."
    }
}

$Version = $Version.Trim().TrimStart([char[]]@('v', 'V'))
$Tag = "v$Version"
Write-Host "Preparing release $Tag (current: v$currentVersion)..."

if (-not $DryRun) {
    $dirty = git -c safe.directory='*' status --porcelain -- ':!.agents'
    if ($LASTEXITCODE -ne 0) { throw "git status failed" }
    if ($dirty) {
        throw "Working tree has uncommitted changes. Commit or stash them before running release.ps1."
    }
}

function Update-TextFile {
    param(
        [string]$RelativePath,
        [string]$Pattern,
        [string]$Replacement,
        [switch]$ForceLf
    )
    $fullPath = Join-Path $RepoRoot $RelativePath
    if (-not (Test-Path $fullPath)) {
        throw "Expected file not found: $fullPath"
    }
    $text = [System.IO.File]::ReadAllText($fullPath)
    $updated = [regex]::Replace($text, $Pattern, $Replacement)
    if ($updated -eq $text) {
        Write-Warning "No version change matched in $RelativePath (already $Version?)"
        return
    }
    if ($ForceLf) {
        $updated = $updated -replace "`r`n", "`n"
    }
    if (-not $DryRun) {
        $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
        [System.IO.File]::WriteAllText($fullPath, $updated, $utf8NoBom)
    }
    Write-Host "  Updated $RelativePath -> $Version"
}

Update-TextFile -RelativePath "crates/waystone-core/src/lib.rs" `
    -Pattern 'pub const WAYSTONE_RELEASE_VERSION: &str = "[^"]+";' `
    -Replacement "pub const WAYSTONE_RELEASE_VERSION: &str = `"$Version`";"

Update-TextFile -RelativePath "crates/waystone-app/ui/app.slint" `
    -Pattern 'in-out property <string> app-version: "[^"]+";' `
    -Replacement "in-out property <string> app-version: `"$Version`";"

Update-TextFile -RelativePath "installer/waystone.iss" `
    -Pattern '#define MyAppVersion "[^"]+"' `
    -Replacement "#define MyAppVersion `"$Version`""

Update-TextFile -RelativePath "scripts/build-installer.ps1" `
    -Pattern '\[string\]\$Version = "[^"]+"' `
    -Replacement "[string]`$Version = `"$Version`""

Update-TextFile -RelativePath "scripts/build-linux.sh" `
    -Pattern 'VERSION="\$\{1:-[^}]+\}"' `
    -Replacement "VERSION=`"`${1:-$Version}`"" `
    -ForceLf

Update-TextFile -RelativePath "scripts/build-macos-dmg.sh" `
    -Pattern 'VERSION="\$\{1:-[^}]+\}"' `
    -Replacement "VERSION=`"`${1:-$Version}`"" `
    -ForceLf

if (-not $SkipChecks) {
    Write-Host "Running cargo clippy --workspace --all-targets -- -D warnings..."
    cargo clippy --workspace --all-targets -- -D warnings
    if ($LASTEXITCODE -ne 0) { throw "cargo clippy failed" }

    Write-Host "Running cargo test --workspace..."
    cargo test --workspace
    if ($LASTEXITCODE -ne 0) { throw "cargo test failed" }
}

if ($DryRun) {
    Write-Host "DryRun enabled: skipping git commit, tag, push, and workflow watch."
    exit 0
}

$existingTag = git -c safe.directory='*' tag -l $Tag
if ($existingTag) {
    throw "Git tag $Tag already exists locally."
}

$releaseFiles = @(
    "crates/waystone-core/src/lib.rs",
    "crates/waystone-app/ui/app.slint",
    "installer/waystone.iss",
    "scripts/build-installer.ps1",
    "scripts/build-linux.sh",
    "scripts/build-macos-dmg.sh"
)

git -c safe.directory='*' add -- @releaseFiles
if ($LASTEXITCODE -ne 0) { throw "git add failed" }

$staged = git -c safe.directory='*' diff --cached --name-only
if ($staged) {
    git -c safe.directory='*' commit -m "release: $Tag"
    if ($LASTEXITCODE -ne 0) { throw "git commit failed" }
} else {
    Write-Host "No staged file changes to commit; tagging current HEAD."
}

git -c safe.directory='*' tag -a $Tag -m "Release $Tag"
if ($LASTEXITCODE -ne 0) { throw "git tag failed" }

git -c safe.directory='*' push origin main
if ($LASTEXITCODE -ne 0) { throw "git push origin main failed" }

git -c safe.directory='*' push origin $Tag
if ($LASTEXITCODE -ne 0) { throw "git push origin $Tag failed" }

Write-Host "Pushed main and tag $Tag."

if ($NoWatch) {
    exit 0
}

Write-Host "Waiting for GitHub Actions Release workflow for $Tag..."
$originUrl = git -c safe.directory='*' remote get-url origin
$repoSlug = $null
if ($originUrl -match 'github\.com[:/]([^/]+/[^/.]+)(?:\.git)?$') {
    $repoSlug = $Matches[1]
}
$repoArgs = if ($repoSlug) { @("--repo", $repoSlug) } else { @() }

$runId = $null
for ($i = 0; $i -lt 24; $i++) {
    Start-Sleep -Seconds 5
    $runsJson = gh run list --workflow release.yml @repoArgs --limit 5 --json databaseId,headBranch,status,url
    if ($LASTEXITCODE -eq 0 -and $runsJson) {
        $runs = $runsJson | ConvertFrom-Json
        $match = $runs | Where-Object { $_.headBranch -eq $Tag } | Select-Object -First 1
        if ($match) {
            $runId = $match.databaseId
            Write-Host "Watching workflow run $runId ($($match.url))..."
            break
        }
    }
}

if (-not $runId) {
    Write-Warning "Could not locate workflow run for $Tag automatically; check 'gh run list --workflow release.yml'."
    exit 0
}

gh run watch $runId @repoArgs --exit-status
if ($LASTEXITCODE -ne 0) { throw "Release workflow run $runId failed" }

gh release view $Tag @repoArgs
if ($LASTEXITCODE -ne 0) { throw "gh release view $Tag failed" }
