# Start Yugodo (yugodo.exe) from this folder and wait until its control interface answers.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File start.ps1 [-Workspace default] [-Focus off] [-Hidden]
#
# -Hidden (or YUGODO_START_HIDDEN=1, what yugodo-mcp and the installer set): start out of sight,
# as an icon in the notification area (menu: show window / quit); the chat panel shows the
# picture and its corner button shows the window. Without it the window opens as before.
#
# Prints one line of JSON: {"ok":true,"pid":1234,"port":4191,"url":"http://127.0.0.1:4191/","home":"...","model":"...","log":"...",
#   "version":"0.1.4","channel":"release","label":"Yugodo v0.1.4 ..."}
# The window picks the port of its own channel (release 4191-4206, dev 4250-4265, test 4270-4285).
# Exit code 0 when the window is open and GET /api/window answered with this process's pid.

param(
    [string]$Workspace = 'default',
    [ValidateSet('on', 'off')][string]$Focus = 'off',
    [int]$TimeoutSeconds = 60,
    [switch]$Hidden
)

$ErrorActionPreference = 'Stop'
# UTF-8 out: Windows PowerShell 5.1 otherwise writes the JSON in the PC's code page
# (cp950 on Traditional Chinese Windows), and a non-ASCII label then does not read as UTF-8.
try { [Console]::OutputEncoding = [Text.Encoding]::UTF8 } catch { }
$home_ = $PSScriptRoot
$exe = Join-Path $home_ 'yugodo.exe'
if (-not (Test-Path $exe)) { Write-Output (@{ ok = $false; error = "missing $exe" } | ConvertTo-Json -Compress); exit 2 }

$logs = Join-Path $home_ 'logs'
New-Item -ItemType Directory -Force $logs | Out-Null
$stamp = Get-Date -Format 'yyyyMMdd-HHmmss-fff'
$errLog = Join-Path $logs "yugodo-$stamp.log"
$outLog = Join-Path $logs "yugodo-$stamp.out.log"

$args_ = @('window', '--focus', $Focus)
if ($Workspace) { $args_ += @('--workspace', $Workspace) }
if ($Hidden -or $env:YUGODO_START_HIDDEN -eq '1') { $args_ += @('--hidden', 'on') }
$proc = Start-Process -FilePath $exe -ArgumentList $args_ -WorkingDirectory $home_ `
    -RedirectStandardError $errLog -RedirectStandardOutput $outLog -WindowStyle Normal -PassThru

$deadline = (Get-Date).AddSeconds($TimeoutSeconds)
$port = $null
$state = $null
while ((Get-Date) -lt $deadline) {
    Start-Sleep -Milliseconds 500
    if ($proc.HasExited) { break }
    if (-not $port) {
        $m = Select-String -Path $errLog -Pattern 'listening on http://127\.0\.0\.1:(\d+)/' -ErrorAction SilentlyContinue
        if ($m) { $port = [int]$m.Matches[0].Groups[1].Value }
    }
    if ($port) {
        try {
            $state = Invoke-RestMethod -UseBasicParsing -TimeoutSec 3 "http://127.0.0.1:$port/api/window"
            if ($state.pid -eq $proc.Id -and $state.open) { break }
        } catch { $state = $null }
    }
}

if ($state -and $state.pid -eq $proc.Id -and $state.open) {
    Write-Output (@{
        ok = $true; pid = $proc.Id; port = $port; url = "http://127.0.0.1:$port/"
        home = $home_; model = $state.model; workspace = $state.workspace; log = $errLog
        version = $state.version; channel = $state.channel; label = $state.label
    } | ConvertTo-Json -Compress)
    exit 0
}

$tail = if (Test-Path $errLog) { (Get-Content $errLog -Tail 15) -join "`n" } else { '' }
$why = if ($proc.HasExited) { "yugodo exited with code $($proc.ExitCode)" } elseif (-not $port) { 'no "listening on" line in the log (all 16 ports of this channel busy? release 4191-4206, dev 4250-4265, test 4270-4285)' } else { "GET /api/window on port $port did not report pid $($proc.Id) with open=true" }
Write-Output (@{ ok = $false; pid = $proc.Id; port = $port; error = $why; log = $errLog; log_tail = $tail } | ConvertTo-Json -Compress)
exit 1
