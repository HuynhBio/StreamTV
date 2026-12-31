# Automated performance and binary-size measurement harness for StreamTV (Windows).
# Usage: .\scripts\bench-perf.ps1 [-SkipBuild] [-TestFilter <pattern>]
param(
    [switch]$SkipBuild,
    [string]$TestFilter = ""
)

$ErrorActionPreference = "Stop"
$Root = Resolve-Path (Join-Path $PSScriptRoot "..")
Set-Location $Root

if (-not $SkipBuild) {
    Write-Host "== Building StreamTV (release) ==" -ForegroundColor Cyan
    cargo build --release
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

function Format-Bytes {
    param([Nullable[long]]$Bytes)
    if ($null -eq $Bytes) { return "missing" }
    $mib = $Bytes / 1MB
    return ("{0:N0} B ({1:N2} MiB)" -f $Bytes, $mib)
}

function Measure-Artifact {
    param([string]$Label, [string]$RelativePath)
    $full = Join-Path $Root $RelativePath
    if (Test-Path $full) {
        $len = (Get-Item $full).Length
        Write-Host ("{0,-34} {1}" -f $Label, (Format-Bytes $len))
        return [long]$len
    }
    Write-Host ("{0,-34} missing ({1})" -f $Label, $RelativePath) -ForegroundColor Yellow
    return $null
}

Write-Host ""
Write-Host "== Artifact Sizes ==" -ForegroundColor Cyan
$exeBytes = Measure-Artifact "streamtv.exe" "target\release\streamtv.exe"
$mpvBytes = Measure-Artifact "libmpv-2.dll" "third_party\mpv\libmpv-2.dll"
$vulkanBytes = Measure-Artifact "vulkan-1.dll" "third_party\vulkan\vulkan-1.dll"

$runtimeTotal = 0L
foreach ($b in @($exeBytes, $mpvBytes, $vulkanBytes)) {
    if ($null -ne $b) { $runtimeTotal += $b }
}
Write-Host ("{0,-34} {1}" -f "Unpacked runtime total", (Format-Bytes $runtimeTotal))

$distDir = Join-Path $Root "dist"
if (Test-Path $distDir) {
    $packages = @(Get-ChildItem -Path (Join-Path $distDir "*") -File -Include *.exe, *.zip, *.7z -ErrorAction SilentlyContinue | Sort-Object Name)
    if ($packages.Count -eq 0) {
        Write-Host ("{0,-34} none in dist/" -f "Installer / packages")
    } else {
        foreach ($pkg in $packages) {
            Write-Host ("{0,-34} {1}" -f $pkg.Name, (Format-Bytes $pkg.Length))
        }
    }
} else {
    Write-Host ("{0,-34} dist/ not present" -f "Installer / packages")
}

Write-Host ""
Write-Host "== Cargo Test Benchmarks ==" -ForegroundColor Cyan
$testArgs = @("test")
if ($TestFilter -ne "") {
    $testArgs += $TestFilter
}
$testArgs += @("--", "--nocapture")
& cargo @testArgs
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Write-Host ""
Write-Host "== Live Telemetry Tip ==" -ForegroundColor DarkGray
Write-Host "Run with STREAMTV_PERF=1 .\target\release\streamtv.exe to capture startup marks, FPS, and RSS MiB."
