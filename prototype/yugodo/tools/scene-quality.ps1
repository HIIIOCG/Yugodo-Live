# Quality gate for a scene: run it after building or changing a room.
#
#   powershell -ExecutionPolicy Bypass -File tools\scene-quality.ps1
#   powershell -ExecutionPolicy Bypass -File tools\scene-quality.ps1 -Port 4193 -Compare
#
# Takes the open window's settings (the first window found on ports
# dev 4250..4265, test 4270..4285, release 4191..4206, or -Port), bakes its props' light the way the window does and
# checks that the baked GI volume lights the surfaces smoothly: measured
# against the bake's own lightmap, no patches, crosses or diamonds (see
# tests/gi_volume_quality.rs). Prints PASS or FAIL, and the parts with the
# most patches by name (feature/prop/group), so you know what to fix.
#
# Builds into its own folder (target/quality), so a window running from
# target/release does not block it. Takes a few minutes (one bake).
param(
    [int]$Port = 0,
    [switch]$Compare
)
$ErrorActionPreference = 'Stop'
$crate = Split-Path -Parent $PSScriptRoot
$ports = if ($Port) { @($Port) } else { @(4250..4265) + @(4270..4285) + @(4191..4206) }
$found = $null
foreach ($p in $ports) {
    try {
        $null = Invoke-RestMethod "http://127.0.0.1:$p/api/window" -TimeoutSec 3
        $found = $p
        break
    } catch {}
}
if (-not $found) {
    Write-Host "No yugodo window is open (ports 4250-4265, 4270-4285, 4191-4206). Open the scene in a window first."
    exit 2
}
$out = Join-Path $crate 'target\out'
New-Item -ItemType Directory -Force $out | Out-Null
$dump = Join-Path $out 'scene-quality-settings.json'
Invoke-WebRequest -UseBasicParsing "http://127.0.0.1:$found/api/window/settings" -OutFile $dump
Write-Host "Scene from the window on port $found -> $dump"
$env:REALISM_SETTINGS = $dump
# Measured from where the window's camera is (the view bias of the lookup).
$eye = (Invoke-RestMethod "http://127.0.0.1:$found/api/window").view.eye
if ($eye) { $env:GI_EYE = ($eye -join ',') }
$env:CARGO_TARGET_DIR = Join-Path $crate 'target\quality'
if ($Compare) { $env:GI_COMPARE = '1' } else { Remove-Item Env:GI_COMPARE -ErrorAction SilentlyContinue }
Push-Location $crate
try {
    # Through cmd: Windows PowerShell turns cargo's progress on stderr into
    # errors (and stops) otherwise.
    $ErrorActionPreference = 'Continue'
    $lines = cmd /c "cargo test --release --test gi_volume_quality -- --ignored --nocapture 2>&1"
    $code = $LASTEXITCODE
    $lines | Where-Object { $_ -notmatch '^\s+(Compiling|Running|Finished)|^warning|^\s*(\||=|-->)|^\s*\d+ \||^\.\.\.$|^\s*$' }
    $broken = ($lines | Select-String -SimpleMatch 'could not compile').Count -gt 0
} finally {
    Pop-Location
}
if ($broken) { Write-Host 'NOT RUN: the code does not compile (see the errors above); nothing was measured.'; exit 3 }
if ($code -eq 0) { Write-Host 'PASS: the baked light is smooth on this scene.' }
else { Write-Host 'FAIL: the baked light has patches on this scene (parts listed above).' }
exit $code
