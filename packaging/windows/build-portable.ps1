# Builds a self-contained Windows Portable ZIP bundle for StreamTV.
# Usage: .\packaging\windows\build-portable.ps1 [-Version 0.1.0] [-SkipBuild]
param(
    [string]$Version = "0.1.0",
    [switch]$SkipBuild
)

$ErrorActionPreference = "Stop"
$Root = Resolve-Path (Join-Path $PSScriptRoot "..\..")
Set-Location $Root

if (-not $SkipBuild) {
    Write-Host "Building StreamTV (release)..."
    cargo build --release
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

$Exe = Join-Path $Root "target\release\streamtv.exe"
$Mpv = Join-Path $Root "third_party\mpv\libmpv-2.dll"
$Vulkan = Join-Path $Root "third_party\vulkan\vulkan-1.dll"

if (-not (Test-Path $Exe)) { throw "Missing $Exe" }
if (-not (Test-Path $Mpv)) { throw "Missing $Mpv (place libmpv-2.dll in third_party/mpv/)" }

$DistDir = Join-Path $Root "dist"
$StageDir = Join-Path $DistDir "StreamTV-$Version-win64-portable"
$ZipPath = Join-Path $DistDir "StreamTV-$Version-win64-portable.zip"

if (Test-Path $StageDir) { Remove-Item -Recurse -Force $StageDir }
if (Test-Path $ZipPath) { Remove-Item -Force $ZipPath }
New-Item -ItemType Directory -Force -Path $StageDir | Out-Null

Copy-Item $Exe $StageDir
Copy-Item $Mpv $StageDir
if (Test-Path $Vulkan) {
    Copy-Item $Vulkan $StageDir
}
Copy-Item (Join-Path $Root "LICENSE") $StageDir
Copy-Item (Join-Path $Root "THIRD_PARTY_NOTICES.md") $StageDir

# Portable marker file: keeps settings.json, streamtv.db, and recordings inside this folder.
Set-Content -Path (Join-Path $StageDir "streamtv.portable") -Value "Portable mode enabled for StreamTV." -Encoding UTF8

Compress-Archive -Path (Join-Path $StageDir "*") -DestinationPath $ZipPath -CompressionLevel Optimal
Write-Host "Portable bundle ready: $ZipPath"

