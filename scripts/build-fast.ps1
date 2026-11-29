# Fast local release build for soupdock.exe and soupdock-cfg.exe -> dist/
# Usage: .\scripts\build-fast.ps1 [-DockOnly] [-SettingsOnly]
param(
    [switch]$DockOnly,
    [switch]$SettingsOnly
)

$ErrorActionPreference = 'Continue'
$root = Split-Path -Parent $PSScriptRoot
$dist = Join-Path $root 'dist'
$sw = [System.Diagnostics.Stopwatch]::StartNew()

Push-Location $root
try {
    $target = (cargo metadata --format-version 1 --no-deps | ConvertFrom-Json).target_directory
    $outDir = Join-Path $target 'fast-release'
    New-Item -ItemType Directory -Force $dist -ErrorAction Stop | Out-Null

    if (-not $SettingsOnly) {
        cargo build --profile fast-release -p muelle --bin soupdock
        if ($LASTEXITCODE) { throw 'cargo build soupdock failed' }
        Move-Item (Join-Path $outDir 'soupdock.exe') (Join-Path $dist 'soupdock.exe') -Force -ErrorAction Stop
    }

    if (-not $DockOnly) {
        Push-Location (Join-Path $root 'apps/settings')
        try {
            pnpm.cmd tauri build --no-bundle -- --profile fast-release
            if ($LASTEXITCODE) { throw 'tauri build failed' }
        } finally { Pop-Location }
        Move-Item (Join-Path $outDir 'soupdock-cfg.exe') (Join-Path $dist 'soupdock-cfg.exe') -Force -ErrorAction Stop
    }

    $sw.Stop()
    Write-Host ("Built in {0:N1}s:" -f $sw.Elapsed.TotalSeconds)
    Get-ChildItem $dist -Filter '*.exe' |
        Select-Object FullName, @{ n = 'MB'; e = { [math]::Round($_.Length / 1MB, 2) } }, LastWriteTime
} finally { Pop-Location }
