<#
.SYNOPSIS
    Builds a minimal IPTV-focused `libmpv-2.dll` (~12-14 MiB, D3D11 + SChannel) directly from Windows.
.DESCRIPTION
    Automatically picks the best available toolchain on Windows:
      1. MSYS2 MINGW64 (native Windows build — fastest, no Linux VM required)
      2. WSL (Ubuntu/Debian/Fedora/Arch cross-compile via MinGW-w64)
      3. Docker Desktop (`ubuntu:24.04` cross-compile container)

    Copies the resulting `libmpv-2.dll` to `dist\minimal-mpv\libmpv-2.dll` and (by default)
    installs it into `third_party\mpv\libmpv-2.dll` (backing up any existing full >25 MiB DLL).
.EXAMPLE
    .\scripts\build-minimal-mpv.ps1 -InstallDeps
    .\scripts\build-minimal-mpv.ps1 -Backend msys2 -InstallDeps
    .\scripts\build-minimal-mpv.ps1 -Backend wsl -WslDistro Ubuntu -InstallDeps
    .\scripts\build-minimal-mpv.ps1 -Backend docker
#>
param(
    [ValidateSet("auto", "msys2", "wsl", "docker")]
    [string]$Backend = "auto",
    [string]$Msys2Root = "",
    [string]$WslDistro = "",
    [string]$FfmpegTag = "n7.1.1",
    [string]$MpvTag = "v0.40.0",
    [string]$LibplaceboTag = "v7.349.0",
    [switch]$InstallDeps,
    [switch]$ForceRebuild,
    [switch]$NoInstallToThirdParty
)

$ErrorActionPreference = "Stop"
$Root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Set-Location $Root

function Convert-ToUnixPath([string]$WinPath, [string]$Prefix) {
    $norm = $WinPath -replace '\\', '/'
    if ($norm -match '^([A-Za-z]):/(.*)$') {
        $drive = $Matches[1].ToLowerInvariant()
        $rest = $Matches[2]
        return "$Prefix/$drive/$rest"
    }
    return $norm
}

function Test-WslReady {
    if (-not (Get-Command wsl.exe -ErrorAction SilentlyContinue)) { return $false }
    try {
        $list = & wsl.exe -l -q 2>$null | Where-Object { $_ -and $_.Trim() -ne "" }
        return ($list.Count -gt 0)
    } catch {
        return $false
    }
}

function Test-DockerReady {
    if (-not (Get-Command docker.exe -ErrorAction SilentlyContinue)) { return $false }
    try {
        & docker.exe info 2>$null | Out-Null
        return ($LASTEXITCODE -eq 0)
    } catch {
        return $false
    }
}

function Find-Msys2Root([string]$ExplicitRoot) {
    if (-not [string]::IsNullOrWhiteSpace($ExplicitRoot)) {
        return $ExplicitRoot
    }
    $candidates = New-Object System.Collections.Generic.List[string]
    if (-not [string]::IsNullOrWhiteSpace($env:MSYS2_ROOT)) {
        $candidates.Add($env:MSYS2_ROOT)
    }
    foreach ($entry in ($env:PATH -split ';')) {
        if ($entry -match '^(.*?)\\(mingw64|ucrt64|clang64|mingw32|usr)\\bin\\?$') {
            $candidates.Add($Matches[1])
        }
    }
    foreach ($p in @(
        "C:\msys64",
        "D:\msys64",
        "E:\msys64",
        "C:\tools\msys64",
        "D:\tools\msys64",
        "D:\SDK\msys64",
        (Join-Path $env:LOCALAPPDATA "msys64")
    )) {
        if (-not [string]::IsNullOrWhiteSpace($p)) { $candidates.Add($p) }
    }
    foreach ($dir in ($candidates | Select-Object -Unique)) {
        if (Test-Path (Join-Path $dir "usr\bin\bash.exe")) {
            return $dir
        }
    }
    return "C:\msys64"
}

$Msys2Root = Find-Msys2Root $Msys2Root
$MsysBash = Join-Path $Msys2Root "usr\bin\bash.exe"
$HasMsys2 = Test-Path $MsysBash
$HasWsl = Test-WslReady
$HasDocker = Test-DockerReady

if ($Backend -eq "auto") {
    if ($HasMsys2) {
        $Backend = "msys2"
    } elseif ($HasWsl) {
        $Backend = "wsl"
    } elseif ($HasDocker) {
        $Backend = "docker"
    } else {
        Write-Host "No supported build backend found on this Windows machine." -ForegroundColor Red
        Write-Host "Install ONE of the following and re-run .\scripts\build-minimal-mpv.ps1 -InstallDeps:" -ForegroundColor Yellow
        Write-Host "  1. MSYS2 (recommended native Windows): winget install MSYS2.MSYS2"
        Write-Host "  2. WSL Ubuntu:                         wsl --install -d Ubuntu"
        Write-Host "  3. Docker Desktop:                     winget install Docker.DockerDesktop"
        Write-Host "  Or run the cloud workflow:             .github/workflows/build-minimal-mpv.yml"
        exit 1
    }
}

$OutDirWin = Join-Path $Root "dist\minimal-mpv"
New-Item -ItemType Directory -Force -Path $OutDirWin | Out-Null

Write-Host "==============================================" -ForegroundColor Cyan
Write-Host " StreamTV Minimal IPTV libmpv-2.dll Builder" -ForegroundColor Cyan
Write-Host " Backend: $Backend | FFmpeg $FfmpegTag | mpv $MpvTag" -ForegroundColor Cyan
Write-Host "==============================================" -ForegroundColor Cyan

switch ($Backend) {
    "msys2" {
        if (-not (Test-Path $MsysBash)) {
            throw "MSYS2 bash not found at $MsysBash. Install MSYS2 (winget install MSYS2.MSYS2) or pass -Msys2Root."
        }
        $msysRootPath = Convert-ToUnixPath $Root ""
        $msysOutPath = Convert-ToUnixPath $OutDirWin ""
        $env:MSYSTEM = "MINGW64"
        $env:CHERE_INVOKING = "1"

        if ($InstallDeps) {
            Write-Host "`n[MSYS2] Installing MINGW64 build toolchain ($Msys2Root)..." -ForegroundColor Yellow
            & $MsysBash -lc "pacman -S --needed --noconfirm git make diffutils mingw-w64-x86_64-toolchain mingw-w64-x86_64-meson mingw-w64-x86_64-ninja mingw-w64-x86_64-nasm mingw-w64-x86_64-pkgconf mingw-w64-x86_64-cmake mingw-w64-x86_64-zlib mingw-w64-x86_64-libass mingw-w64-x86_64-python-jinja"
            if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
        }

        Write-Host "`n[MSYS2] Running packaging/windows/build-minimal-mpv.sh..." -ForegroundColor Yellow
        $forceVal = if ($ForceRebuild) { "1" } else { "0" }
        $cmd = "cd '$msysRootPath' && FORCE_REBUILD='$forceVal' FFMPEG_TAG='$FfmpegTag' MPV_TAG='$MpvTag' LIBPLACEBO_TAG='$LibplaceboTag' bash packaging/windows/build-minimal-mpv.sh '$msysOutPath'"
        & $MsysBash -lc $cmd
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    }

    "wsl" {
        if (-not (Get-Command wsl.exe -ErrorAction SilentlyContinue)) {
            throw "wsl.exe not found. Run 'wsl --install -d Ubuntu' first."
        }
        $wslArgs = @()
        if (-not [string]::IsNullOrWhiteSpace($WslDistro)) {
            $wslArgs += @("-d", $WslDistro)
        }
        $wslRootPath = Convert-ToUnixPath $Root "/mnt"
        $wslOutPath = Convert-ToUnixPath $OutDirWin "/mnt"

        if ($InstallDeps) {
            Write-Host "`n[WSL] Installing MinGW-w64 cross-compile toolchain..." -ForegroundColor Yellow
            $depCmd = 'if command -v apt-get >/dev/null 2>&1; then sudo apt-get update && sudo apt-get install -y mingw-w64 meson ninja-build nasm yasm pkg-config git cmake python3; elif command -v dnf >/dev/null 2>&1; then sudo dnf install -y mingw64-gcc mingw64-gcc-c++ meson ninja-build nasm yasm pkgconf-pkg-config git cmake python3; elif command -v pacman >/dev/null 2>&1; then sudo pacman -S --needed --noconfirm mingw-w64-gcc meson ninja nasm yasm pkgconf git cmake python; else echo "Install mingw-w64 meson ninja nasm yasm pkg-config git cmake python3 manually" >&2; exit 1; fi'
            & wsl.exe @wslArgs -- bash -lc $depCmd
            if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
        }

        Write-Host "`n[WSL] Cross-compiling minimal IPTV libmpv-2.dll..." -ForegroundColor Yellow
        $forceVal = if ($ForceRebuild) { "1" } else { "0" }
        $cmd = "cd '$wslRootPath' && FORCE_REBUILD='$forceVal' FFMPEG_TAG='$FfmpegTag' MPV_TAG='$MpvTag' LIBPLACEBO_TAG='$LibplaceboTag' bash packaging/windows/build-minimal-mpv.sh '$wslOutPath'"
        & wsl.exe @wslArgs -- bash -lc $cmd
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    }

    "docker" {
        if (-not (Test-DockerReady)) {
            throw "Docker Desktop is not running or not installed."
        }
        Write-Host "`n[Docker] Cross-compiling minimal IPTV libmpv-2.dll in ubuntu:24.04..." -ForegroundColor Yellow
        $inner = "apt-get update && apt-get install -y mingw-w64 meson ninja-build nasm yasm pkg-config git cmake python3 && cd /src && FFMPEG_TAG='$FfmpegTag' MPV_TAG='$MpvTag' LIBPLACEBO_TAG='$LibplaceboTag' bash packaging/windows/build-minimal-mpv.sh /src/dist/minimal-mpv"
        & docker.exe run --rm -v "${Root}:/src" ubuntu:24.04 bash -lc $inner
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    }
}

$BuiltDll = Join-Path $OutDirWin "libmpv-2.dll"
if (-not (Test-Path $BuiltDll)) {
    throw "Build finished but $BuiltDll was not found."
}

$NewBytes = (Get-Item $BuiltDll).Length
$NewHash = (Get-FileHash -LiteralPath $BuiltDll -Algorithm SHA256).Hash.ToLowerInvariant()
Write-Host ("`nMinimal libmpv-2.dll ready: {0:N0} B ({1:N2} MiB)" -f $NewBytes, ($NewBytes / 1MB)) -ForegroundColor Green
Write-Host ("SHA-256: $NewHash")

$ThirdPartyDll = Join-Path $Root "third_party\mpv\libmpv-2.dll"
if (-not $NoInstallToThirdParty) {
    New-Item -ItemType Directory -Force -Path (Split-Path $ThirdPartyDll -Parent) | Out-Null
    if (Test-Path $ThirdPartyDll) {
        $OldBytes = (Get-Item $ThirdPartyDll).Length
        if ($OldBytes -gt 25 * 1024 * 1024) {
            $Backup = "$ThirdPartyDll.full.bak"
            if (-not (Test-Path $Backup)) {
                Copy-Item $ThirdPartyDll $Backup -Force
                Write-Host ("Backed up previous full libmpv-2.dll ({0:N2} MiB) -> third_party\mpv\libmpv-2.dll.full.bak" -f ($OldBytes / 1MB)) -ForegroundColor DarkGray
            }
        }
        $SavedPct = if ($OldBytes -gt 0) { (1.0 - ($NewBytes / $OldBytes)) * 100.0 } else { 0.0 }
        Write-Host ("Size delta vs previous DLL: {0:N2} MiB -> {1:N2} MiB (-{2:N1}%)" -f ($OldBytes / 1MB), ($NewBytes / 1MB), $SavedPct) -ForegroundColor Cyan
    }
    Copy-Item $BuiltDll $ThirdPartyDll -Force
    Write-Host "Installed minimal DLL to: $ThirdPartyDll" -ForegroundColor Green
    Write-Host "Next step: run .\scripts\build-windows.ps1 -SkipBuild to package < 10 MiB Setup.exe / Portable .7z!" -ForegroundColor Cyan
}
