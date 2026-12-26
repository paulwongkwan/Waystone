[CmdletBinding()]
param(
    [string]$Version = "0.1.0-beta.27",
    [ValidateSet("x64", "arm64")]
    [string]$Arch = "x64",
    [switch]$SkipBuild
)

$ErrorActionPreference = "Stop"
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Set-Location $RepoRoot

$TargetTriple = if ($Arch -eq "arm64") { "aarch64-pc-windows-msvc" } else { $null }

if (-not $SkipBuild) {
    $env:WAYSTONE_RELEASE_VERSION = $Version
    if ($TargetTriple) {
        Write-Host "Building Waystone release binary ($TargetTriple, WAYSTONE_RELEASE_VERSION=$Version)..."
        cargo build --release --target $TargetTriple
    } else {
        Write-Host "Building Waystone release binary (WAYSTONE_RELEASE_VERSION=$Version)..."
        cargo build --release
    }
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build --release failed with exit code $LASTEXITCODE"
    }
}

$ExePath = if ($TargetTriple) {
    Join-Path $RepoRoot "target\$TargetTriple\release\waystone.exe"
} else {
    Join-Path $RepoRoot "target\release\waystone.exe"
}
if (-not (Test-Path $ExePath)) {
    throw "Release binary not found at $ExePath"
}

function Find-Iscc {
    $cmd = Get-Command "ISCC.exe" -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    $candidates = @(
        "C:\Program Files (x86)\Inno Setup 6\ISCC.exe",
        "C:\Program Files\Inno Setup 6\ISCC.exe",
        (Join-Path $env:LOCALAPPDATA "Programs\Inno Setup 6\ISCC.exe")
    )
    foreach ($p in $candidates) {
        if ($p -and (Test-Path $p)) { return $p }
    }
    return $null
}

$IsccPath = Find-Iscc
if (-not $IsccPath) {
    throw "Inno Setup 6 compiler (ISCC.exe) not found. Install JRSoftware.InnoSetup (e.g. winget install JRSoftware.InnoSetup)."
}

$DistDir = Join-Path $RepoRoot "dist"
New-Item -ItemType Directory -Force -Path $DistDir | Out-Null

$IssPath = Join-Path $RepoRoot "installer\waystone.iss"
Write-Host "Compiling installer with $IsccPath (Version=$Version, Arch=$Arch)..."
& $IsccPath "/DMyAppVersion=$Version" "/DMyAppArch=$Arch" "/DMyAppExe=$ExePath" $IssPath
if ($LASTEXITCODE -ne 0) {
    throw "ISCC.exe failed with exit code $LASTEXITCODE"
}

$SetupName = "Waystone-$Version-$Arch-setup.exe"
$SetupPath = Join-Path $DistDir $SetupName
if (-not (Test-Path $SetupPath)) {
    throw "Expected installer not created at $SetupPath"
}

$PortableName = "Waystone-$Version-$Arch-portable.zip"
$PortablePath = Join-Path $DistDir $PortableName
if (Test-Path $PortablePath) {
    Remove-Item -Force $PortablePath
}

Write-Host "Creating portable zip $PortableName..."
Compress-Archive -Path @(
    $ExePath,
    (Join-Path $RepoRoot "README.md"),
    (Join-Path $RepoRoot "README.zh-HK.md")
) -DestinationPath $PortablePath -CompressionLevel Optimal

$SumsPath = Join-Path $DistDir "SHA256SUMS.txt"
$Lines = @()
foreach ($artifact in @($SetupPath, $PortablePath)) {
    $hash = (Get-FileHash -Path $artifact -Algorithm SHA256).Hash.ToLowerInvariant()
    $name = [System.IO.Path]::GetFileName($artifact)
    $Lines += "$hash  $name"
}
$utf8NoBom = [System.Text.UTF8Encoding]::new($false)
[System.IO.File]::WriteAllText($SumsPath, (($Lines -join "`r`n") + "`r`n"), $utf8NoBom)

Write-Host "Installer build complete:"
Get-ChildItem $DistDir | Format-Table Name, Length, LastWriteTime -AutoSize
Write-Host "SHA256SUMS.txt:"
Get-Content $SumsPath
