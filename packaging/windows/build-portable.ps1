# Builds a self-contained Windows Portable bundle (.7z LZMA2 or .zip) for StreamTV.
# Usage: .\packaging\windows\build-portable.ps1 [-Version 0.1.0] [-SkipBuild] [-Format 7z|zip]
param(
    [string]$Version = "0.1.0",
    [switch]$SkipBuild,
    [ValidateSet("7z", "zip")]
    [string]$Format = "7z"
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

if (-not (Test-Path $Exe)) { throw "Missing $Exe" }
if (-not (Test-Path $Mpv)) { throw "Missing $Mpv (place libmpv-2.dll in third_party/mpv/)" }

$ExeBytes = (Get-Item $Exe).Length
$MaxExeBytes = 10 * 1024 * 1024
Write-Host ("streamtv.exe size: {0:N0} B ({1:N2} MiB)" -f $ExeBytes, ($ExeBytes / 1MB))
if ($ExeBytes -ge $MaxExeBytes) {
    throw ("Size gate failed: streamtv.exe ({0:N2} MiB) exceeds 10 MiB budget" -f ($ExeBytes / 1MB))
}

$DistDir = Join-Path $Root "dist"
$StageDir = Join-Path $DistDir "StreamTV-$Version-win64-portable"

if (Test-Path $StageDir) { Remove-Item -Recurse -Force $StageDir }
New-Item -ItemType Directory -Force -Path $StageDir | Out-Null

Copy-Item $Exe $StageDir
Copy-Item $Mpv $StageDir
Copy-Item (Join-Path $Root "LICENSE") $StageDir
Copy-Item (Join-Path $Root "THIRD_PARTY_NOTICES.md") $StageDir

# Portable marker file: keeps settings.json, streamtv.db, and recordings inside this folder.
Set-Content -Path (Join-Path $StageDir "streamtv.portable") -Value "Portable mode enabled for StreamTV." -Encoding UTF8

$SevenZ = @("7z.exe", "C:\Program Files\7-Zip\7z.exe", "C:\Program Files (x86)\7-Zip\7z.exe") |
    Where-Object { Get-Command $_ -ErrorAction SilentlyContinue } |
    Select-Object -First 1

if ($Format -eq "7z" -and $SevenZ) {
    $OutPath = Join-Path $DistDir "StreamTV-$Version-win64-portable.7z"
    if (Test-Path $OutPath) { Remove-Item -Force $OutPath }
    & $SevenZ a -t7z -m0=lzma2 -mx=9 -ms=on $OutPath (Join-Path $StageDir "*") | Out-Null
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
} else {
    $OutPath = Join-Path $DistDir "StreamTV-$Version-win64-portable.zip"
    if (Test-Path $OutPath) { Remove-Item -Force $OutPath }
    Compress-Archive -Path (Join-Path $StageDir "*") -DestinationPath $OutPath -CompressionLevel Optimal
}

$PkgBytes = (Get-Item $OutPath).Length
Write-Host ("Portable bundle ready: {0} ({1:N0} B / {2:N2} MiB)" -f $OutPath, $PkgBytes, ($PkgBytes / 1MB))
