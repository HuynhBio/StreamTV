<#
.SYNOPSIS
    Minimal Windows build script for StreamTV: checks dependencies, ensures minimal
    libmpv-2.dll (building it automatically if missing or oversized), and builds
    a maximally size-optimized streamtv.exe using the pinned nightly toolchain
    (`rust-toolchain.toml` + `-Z build-std=std,panic_abort` + `panic_immediate_abort`).
.EXAMPLE
    .\scripts\build-windows.ps1
    .\scripts\build-windows.ps1 -ForceRebuildMpv
    .\scripts\build-windows.ps1 -MpvBackend msys2 -Msys2Root D:\msys64
#>
param(
    [ValidateSet("auto", "msys2", "wsl", "docker")]
    [string]$MpvBackend = "auto",
    [string]$Msys2Root = "",
    [string]$TargetTriple = "x86_64-pc-windows-msvc",
    [switch]$ForceRebuildMpv
)

$ErrorActionPreference = "Stop"
$Root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Set-Location $Root

Write-Host "========================================" -ForegroundColor Cyan
Write-Host " StreamTV Windows Build ($TargetTriple)" -ForegroundColor Cyan
Write-Host "========================================" -ForegroundColor Cyan

# 1. Check Rust pinned nightly toolchain & rust-src (from rust-toolchain.toml)
Write-Host "`n[1/3] Checking build dependencies..." -ForegroundColor Yellow
foreach ($tool in @("cargo", "rustc")) {
    if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) {
        throw "Missing required tool '$tool'. Install Rust from https://rustup.rs and re-run."
    }
}
$RustcVer = (rustc --version)
Write-Host "  rustc: $RustcVer"
Write-Host "  cargo: $(cargo --version)"
if ($RustcVer -notmatch 'nightly') {
    throw "Expected pinned nightly toolchain from rust-toolchain.toml, got: $RustcVer"
}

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

# 3. Build maximally size-optimized release executable via pinned nightly + build-std
Write-Host "`n[3/3] Building release executable (nightly -Z build-std + panic_immediate_abort)..." -ForegroundColor Yellow
$env:STREAMTV_SKIP_DLL_FETCH = "1"
$env:CARGO_PROFILE_RELEASE_PANIC = "immediate-abort"
cargo build --release --target $TargetTriple -Z panic-immediate-abort -Z build-std=std,panic_abort
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$TargetRelDir = Join-Path $Root "target\$TargetTriple\release"
$BuiltExe = Join-Path $TargetRelDir "streamtv.exe"
if (-not (Test-Path $BuiltExe)) {
    throw "Build finished but $BuiltExe was not found."
}

# Mirror to target\release\ so packaging scripts and shortcuts always find the latest binary & DLL
$CompatRelDir = Join-Path $Root "target\release"
New-Item -ItemType Directory -Force -Path $CompatRelDir | Out-Null
$OutExe = Join-Path $CompatRelDir "streamtv.exe"
Copy-Item $BuiltExe $OutExe -Force

$OutMpv = Join-Path $CompatRelDir "libmpv-2.dll"
if (Test-Path $MpvDll) {
    Copy-Item $MpvDll $OutMpv -Force
    Copy-Item $MpvDll (Join-Path $TargetRelDir "libmpv-2.dll") -Force
}

$ExeBytes = (Get-Item $OutExe).Length
Write-Host "`n=== Windows Build Complete ===" -ForegroundColor Green
Write-Host ("  Executable: {0} ({1:N0} B / {2:N2} MiB / {3:N2} MB)" -f $OutExe, $ExeBytes, ($ExeBytes / 1MB), ($ExeBytes / 1000000))
if (Test-Path $OutMpv) {
    $OutMpvBytes = (Get-Item $OutMpv).Length
    Write-Host ("  libmpv-2:   {0} ({1:N0} B / {2:N2} MiB)" -f $OutMpv, $OutMpvBytes, ($OutMpvBytes / 1MB))
}
