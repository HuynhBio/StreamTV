<#
.SYNOPSIS
    Unified Windows release build & packaging script for StreamTV.
.DESCRIPTION
    Runs unit tests, compiles the optimized release binary (`streamtv.exe`), enforces the
    < 10 MiB binary size budget, builds the Windows Portable bundle (.7z LZMA2 or .zip),
    builds the Inno Setup installer (`Setup.exe`) when ISCC is installed, and writes SHA-256 sums.
.EXAMPLE
    .\scripts\build-windows.ps1
    .\scripts\build-windows.ps1 -Target portable -PortableFormat 7z -SkipTests
    .\scripts\build-windows.ps1 -SkipBuild
#>
param(
    [string]$Version = "",
    [ValidateSet("all", "binary", "portable", "installer")]
    [string]$Target = "all",
    [ValidateSet("7z", "zip")]
    [string]$PortableFormat = "7z",
    [switch]$SkipTests,
    [switch]$SkipBuild,
    [switch]$SkipSizeGate
)

$ErrorActionPreference = "Stop"
$Root = Resolve-Path (Join-Path $PSScriptRoot "..")
Set-Location $Root

if ([string]::IsNullOrWhiteSpace($Version)) {
    $toml = Get-Content (Join-Path $Root "Cargo.toml") -Raw
    if ($toml -match '(?m)^version\s*=\s*"([^"]+)"') {
        $Version = $Matches[1]
    } else {
        $Version = "0.1.0"
    }
}

Write-Host "========================================" -ForegroundColor Cyan
Write-Host " StreamTV Windows Build (v$Version)" -ForegroundColor Cyan
Write-Host " Target: $Target | Portable: $PortableFormat" -ForegroundColor Cyan
Write-Host "========================================" -ForegroundColor Cyan

if (-not $SkipTests) {
    Write-Host "`n[1/4] Running unit tests (cargo test)..." -ForegroundColor Yellow
    cargo test
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
} else {
    Write-Host "`n[1/4] Skipping unit tests (-SkipTests)." -ForegroundColor DarkGray
}

if (-not $SkipBuild) {
    Write-Host "`n[2/4] Building optimized release binary (cargo build --release)..." -ForegroundColor Yellow
    cargo build --release
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
} else {
    Write-Host "`n[2/4] Skipping release build (-SkipBuild)." -ForegroundColor DarkGray
}

$Exe = Join-Path $Root "target\release\streamtv.exe"
if (-not (Test-Path $Exe)) {
    throw "Missing release binary: $Exe"
}

$ExeBytes = (Get-Item $Exe).Length
$MaxExeBytes = 10 * 1024 * 1024
Write-Host ("`nstreamtv.exe: {0:N0} B ({1:N2} MiB)" -f $ExeBytes, ($ExeBytes / 1MB)) -ForegroundColor Green
if (-not $SkipSizeGate -and $ExeBytes -ge $MaxExeBytes) {
    throw ("Size gate failed: streamtv.exe ({0:N2} MiB) exceeds 10 MiB budget (use -SkipSizeGate to override)." -f ($ExeBytes / 1MB))
}

$DistDir = Join-Path $Root "dist"
New-Item -ItemType Directory -Force -Path $DistDir | Out-Null
$Artifacts = [System.Collections.Generic.List[string]]::new()

# Always copy standalone binary into dist/
$DistExe = Join-Path $DistDir "streamtv-$Version-win64.exe"
Copy-Item $Exe $DistExe -Force
$Artifacts.Add($DistExe)

$Mpv = Join-Path $Root "third_party\mpv\libmpv-2.dll"
if (Test-Path $Mpv) {
    $MpvBytes = (Get-Item $Mpv).Length
    Write-Host ("libmpv-2.dll: {0:N0} B ({1:N2} MiB)" -f $MpvBytes, ($MpvBytes / 1MB))
    if ($MpvBytes -gt 25 * 1024 * 1024) {
        Write-Host "  Note: third_party/mpv/libmpv-2.dll is the full desktop build (>25 MiB). Build the minimal IPTV DLL via packaging/windows/build-minimal-mpv.sh for a < 10 MiB packed installer." -ForegroundColor DarkYellow
    }
}

if ($Target -in @("all", "portable")) {
    Write-Host "`n[3/4] Building Windows Portable bundle ($PortableFormat)..." -ForegroundColor Yellow
    if (-not (Test-Path $Mpv)) {
        throw "Missing $Mpv — run cargo build --release without STREAMTV_SKIP_DLL_FETCH or place libmpv-2.dll in third_party/mpv/."
    }
    & (Join-Path $Root "packaging\windows\build-portable.ps1") -Version $Version -SkipBuild -Format $PortableFormat
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    $Port7z = Join-Path $DistDir "StreamTV-$Version-win64-portable.7z"
    $PortZip = Join-Path $DistDir "StreamTV-$Version-win64-portable.zip"
    if ($PortableFormat -eq "7z" -and (Test-Path $Port7z)) {
        $Artifacts.Add($Port7z)
    } elseif (Test-Path $PortZip) {
        $Artifacts.Add($PortZip)
    }
} else {
    Write-Host "`n[3/4] Skipping Portable bundle (Target=$Target)." -ForegroundColor DarkGray
}

if ($Target -in @("all", "installer")) {
    Write-Host "`n[4/4] Building Inno Setup installer (LZMA2/ultra64)..." -ForegroundColor Yellow
    $Iscc = @(
        "iscc.exe",
        "C:\Program Files (x86)\Inno Setup 6\ISCC.exe",
        "C:\Program Files\Inno Setup 6\ISCC.exe"
    ) | Where-Object { Get-Command $_ -ErrorAction SilentlyContinue } | Select-Object -First 1

    if (-not $Iscc) {
        if ($Target -eq "installer") {
            throw "Inno Setup 6 (ISCC.exe) not found. Install Inno Setup 6 and re-run."
        }
        Write-Host "  Inno Setup 6 (ISCC.exe) not found on PATH — skipping Setup.exe." -ForegroundColor DarkYellow
    } else {
        if (-not (Test-Path $Mpv)) {
            throw "Missing $Mpv — required for Setup.exe."
        }
        $IssPath = Join-Path $Root "packaging\windows\streamtv.iss"
        & $Iscc "/DMyAppVersion=$Version" $IssPath
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
        $SetupExe = Join-Path $DistDir "StreamTV-$Version-win64-setup.exe"
        if (Test-Path $SetupExe) {
            $Artifacts.Add($SetupExe)
        }
    }
} else {
    Write-Host "`n[4/4] Skipping Installer (Target=$Target)." -ForegroundColor DarkGray
}

# Generate SHA-256 checksums & print summary
$SumFile = Join-Path $DistDir "SHA256SUMS-windows.txt"
$SumLines = [System.Collections.Generic.List[string]]::new()
Write-Host "`n=== Windows Build Summary ===" -ForegroundColor Cyan
foreach ($f in $Artifacts) {
    $item = Get-Item $f
    $hash = (Get-FileHash -LiteralPath $f -Algorithm SHA256).Hash.ToLowerInvariant()
    $SumLines.Add("$hash  $($item.Name)")
    Write-Host ("  {0,-44} {1,12:N0} B ({2,6:N2} MiB)" -f $item.Name, $item.Length, ($item.Length / 1MB))
}
Set-Content -Path $SumFile -Value $SumLines -Encoding UTF8
Write-Host "Checksums written to: $SumFile" -ForegroundColor Green
