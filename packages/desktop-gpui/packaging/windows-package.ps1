#requires -Version 5.1
<#
.SYNOPSIS
  Build a portable Windows test bundle for the standalone GPUI PoC.
.DESCRIPTION
  Produces target/gpui-poc-windows-<arch>.zip with the release binary and
  README. FFmpeg is expected on PATH for the video spike; code signing and
  auto-updater packaging are intentionally out of scope for this experiment.
.PARAMETER SkipBuild
  Reuse an existing target/release/agent-wechat-desktop-gpui.exe.
#>
param([switch]$SkipBuild)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$exe = Join-Path $root 'target/release/agent-wechat-desktop-gpui.exe'

if (-not $SkipBuild) {
    Push-Location $root
    try {
        cargo +1.100.1 build --release --locked
    }
    finally {
        Pop-Location
    }
}

if (-not (Test-Path -LiteralPath $exe)) {
    throw "Missing built binary: $exe"
}

$ffmpeg = Get-Command ffmpeg -ErrorAction SilentlyContinue
if (-not $ffmpeg) {
    Write-Warning 'ffmpeg was not found on PATH; the video spike will report a decode error.'
}

$stage = Join-Path $root 'target/gpui-poc-bundle'
if (Test-Path -LiteralPath $stage) {
    Remove-Item -LiteralPath $stage -Recurse -Force
}
New-Item -ItemType Directory -Path $stage | Out-Null
Copy-Item -LiteralPath $exe -Destination $stage
Copy-Item -LiteralPath (Join-Path $root 'README.md') -Destination $stage

$arch = if ([Environment]::Is64BitOperatingSystem) { [Environment]::GetEnvironmentVariable('PROCESSOR_ARCHITECTURE') } else { 'x86' }
$zip = Join-Path $root "target/gpui-poc-windows-$arch.zip"
if (Test-Path -LiteralPath $zip) {
    Remove-Item -LiteralPath $zip -Force
}
Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $zip
Write-Host "Created $zip"
