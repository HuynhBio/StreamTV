<#
.SYNOPSIS
    Minimal Windows build script for StreamTV: checks dependencies, ensures minimal
    libmpv-2.dll (building it automatically if missing or full-sized), and builds streamtv.exe.
.EXAMPLE
    .\scripts\build-windows.ps1
    .\scripts\build-windows.ps1 -ForceRebuildMpv
    .\scripts\build-windows.ps1 -MpvBackend msys2 -Msys2Root D:\msys64
#>
param(
    [ValidateSet("auto", "msys2", "wsl", "docker")]
    [string]$MpvBackend = "auto",
    [string]$Msys2Root = "",
    [switch]$ForceRebuildMpv
)

$ErrorActionPreference = "Stop"
$Root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Set-Location $Root

Write-Host "========================================" -ForegroundColor Cyan
Write-Host " StreamTV Windows Build" -ForegroundColor Cyan
Write-Host "========================================" -ForegroundColor Cyan

# 1. Check Rust toolchain
Write-Host "`n[1/3] Checking build dependencies..." -ForegroundColor Yellow
foreach ($tool in @("cargo", "rustc")) {
    if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) {
        throw "Missing required tool '$tool'. Install Rust from https://rustup.rs and re-run."
    }
}
Write-Host "  rustc: $(rustc --version)"
Write-Host "  cargo: $(cargo --version)"

# 2. Check minimal libmpv-2.dll (<= 20 MiB); if missing or larger, check deps & build it
Write-Host "`n[2/3] Checking minimal libmpv-2.dll..." -ForegroundColor Yellow
$MpvDll = Join-Path $Root "third_party\mpv\libmpv-2.dll"
$MaxMinimalBytes = 20 * 1024 * 1024
$NeedMinimalMpv = $ForceRebuildMpv.IsPresent

if (-not (Test-Path $MpvDll)) {
    Write-Host "  third_party\mpv\libmpv-2.dll not found -> building minimal IPTV libmpv-2.dll..." -ForegroundColor DarkYellow
    $NeedMinimalMpv = $true
} elseif (-not $NeedMinimalMpv) {
    $MpvBytes = (Get-Item $MpvDll).Length
    if ($MpvBytes -gt $MaxMinimalBytes) {
        Write-Host ("  Found oversized libmpv-2.dll ({0:N2} MiB > 20 MiB) -> rebuilding minimal IPTV libmpv-2.dll..." -f ($MpvBytes / 1MB)) -ForegroundColor DarkYellow
        $NeedMinimalMpv = $true
    } else {
        Write-Host ("  Minimal libmpv-2.dll ready: {0:N0} B ({1:N2} MiB)" -f $MpvBytes, ($MpvBytes / 1MB)) -ForegroundColor Green
    }
}

if ($NeedMinimalMpv) {
    $mpvArgs = @{
        Backend      = $MpvBackend
        InstallDeps  = $true
        ForceRebuild = $true
    }
    if (-not [string]::IsNullOrWhiteSpace($Msys2Root)) {
        $mpvArgs["Msys2Root"] = $Msys2Root
    }
    & (Join-Path $PSScriptRoot "build-minimal-mpv.ps1") @mpvArgs
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

# 3. Build optimized release executable
Write-Host "`n[3/3] Building release executable (cargo build --release)..." -ForegroundColor Yellow
$env:STREAMTV_SKIP_DLL_FETCH = "1"
cargo build --release
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$Exe = Join-Path $Root "target\release\streamtv.exe"
$OutMpv = Join-Path $Root "target\release\libmpv-2.dll"
if (-not (Test-Path $Exe)) {
    throw "Build finished but $Exe was not found."
}

$ExeBytes = (Get-Item $Exe).Length
Write-Host "`n=== Windows Build Complete ===" -ForegroundColor Green
Write-Host ("  Executable: {0} ({1:N0} B / {2:N2} MiB / {3:N2} MB)" -f $Exe, $ExeBytes, ($ExeBytes / 1MB), ($ExeBytes / 1000000))
if (Test-Path $OutMpv) {
    $OutMpvBytes = (Get-Item $OutMpv).Length
    Write-Host ("  libmpv-2:   {0} ({1:N0} B / {2:N2} MiB)" -f $OutMpv, $OutMpvBytes, ($OutMpvBytes / 1MB))
}
