# Let web chats (claude.ai, chatgpt.com) operate Yugodo on this PC, through the
# Yugodo relay. Opt-in: nothing here runs unless the user (or their AI) starts it.
#
#   powershell -ExecutionPolicy Bypass -File "$env:LOCALAPPDATA\Yugodo\web-chat.ps1"            # turn on, print the connector URL
#   ... web-chat.ps1 -Stop      # turn off (stops the MCP HTTP server and the relay agent from this folder)
#   ... web-chat.ps1 -Rotate    # new connector URL; the old one stops working (use if it leaked)
#   ... web-chat.ps1 -Revoke    # delete this PC's relay account and turn off
#
# How it works: yugodo-mcp.exe serves MCP on 127.0.0.1 only; yugodo-relay-agent.exe
# dials OUT to the relay (no port is opened on this PC) and forwards what the
# connector URL receives. In HTTP mode yugodo-mcp switches off tools that take
# file paths on this PC or close the window.
# Settings: YUGODO_RELAY (relay base URL), YUGODO_MCP_PORT (default 4210).

param([switch]$Stop, [switch]$Rotate, [switch]$Revoke)

$ErrorActionPreference = 'Stop'
$dir = $PSScriptRoot
$relay = if ($env:YUGODO_RELAY) { $env:YUGODO_RELAY.TrimEnd('/') } else { 'https://yugodo-relay.hiiiodigital.com' }
$port = if ($env:YUGODO_MCP_PORT) { [int]$env:YUGODO_MCP_PORT } else { 4210 }
$mcpExe = Join-Path $dir 'yugodo-mcp.exe'
$agentExe = Join-Path $dir 'yugodo-relay-agent.exe'
$state = Join-Path $dir 'relay.json'
$secretFile = Join-Path $dir 'relay-agent-secret.txt'
$tokenFile = Join-Path $dir 'mcp-token.txt'
function Say([string]$t) { Write-Host "[Yugodo] $t" }

function Get-Ours([string]$name) {
    $expected = Join-Path $dir "$name.exe"
    @(Get-Process $name -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $expected })
}
function Stop-Ours {
    $list = @(Get-Ours 'yugodo-relay-agent') + @(Get-Ours 'yugodo-mcp' | Where-Object { (Get-CimInstance Win32_Process -Filter "ProcessId=$($_.Id)").CommandLine -match '--http' })
    foreach ($p in $list) {
        Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
    }
}
function Protect-File([string]$path) {
    # only the current Windows user can read it
    & icacls $path /inheritance:r /grant:r "$($env:USERNAME):(R,W)" | Out-Null
}
function Read-State { if (Test-Path $state) { Get-Content -Raw $state | ConvertFrom-Json } else { $null } }
function Save-State($obj) {
    $obj | ConvertTo-Json -Compress | Set-Content -Encoding ASCII $state
    Protect-File $state
}
function Call-Relay([string]$path, [string]$secret) {
    $h = @{}; if ($secret) { $h.Authorization = "Bearer $secret" }
    Invoke-RestMethod -Method Post -Uri "$relay$path" -Headers $h -UseBasicParsing
}

foreach ($f in @($mcpExe, $agentExe)) { if (-not (Test-Path $f)) { Say "找不到 $f，請先重新安裝 Yugodo。"; return } }
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

if ($Stop) { Stop-Ours; Say '網頁版連線已關閉。'; return }

$s = Read-State
if ($Revoke) {
    Stop-Ours
    if ($s) { try { Call-Relay "/u/$($s.user)/revoke" ((Get-Content -Raw $secretFile).Trim()) | Out-Null } catch { Say "中繼撤銷失敗（可能已撤銷）：$($_.Exception.Message)" } }
    Remove-Item -Force -ErrorAction SilentlyContinue $state, $secretFile
    Say '已刪除這台電腦的網頁版連線，原本的連接器網址已失效。'
    return
}

# 1. register once
if (-not $s -or -not (Test-Path $secretFile)) {
    try { $r = Call-Relay '/register' $null } catch { Say "連不上中繼 $relay：$($_.Exception.Message)"; return }
    # (Set-Content with -NoNewline before positional arguments silently writes nothing on PowerShell 5.1)
    [IO.File]::WriteAllText($secretFile, $r.agentSecret)
    Protect-File $secretFile
    $s = [pscustomobject]@{ relay = $relay; user = $r.user; mcpPath = $r.mcpPath }
    Save-State $s
}
if ($Rotate) {
    $r = Call-Relay "/u/$($s.user)/rotate" ((Get-Content -Raw $secretFile).Trim())
    $s.mcpPath = $r.mcpPath; Save-State $s
    Say '已換新的連接器網址，舊的立刻失效。'
}

# 2. MCP over HTTP on 127.0.0.1 (one per install)
$server = @(Get-Ours 'yugodo-mcp' | Where-Object { (Get-CimInstance Win32_Process -Filter "ProcessId=$($_.Id)").CommandLine -match '--http' })
if ($server.Count -gt 1) { throw 'More than one web MCP process for this installation. Stop web chat and retry.' }
if ($server.Count -eq 0) {
    if (-not $env:YUGODO_MCP_PORT -and (Get-NetTCPConnection -State Listen -LocalPort $port -ErrorAction SilentlyContinue)) { $port = 0 }
    $server = @(Start-Process -FilePath $mcpExe -ArgumentList @('serve', '--http', '--port', "$port", '--token-file', "`"$tokenFile`"") -WindowStyle Hidden -PassThru)
}
# Use only the endpoint actually owned by this installation's live process.
$listener = $null
for ($i = 0; $i -lt 30; $i++) {
    if ($server[0].HasExited) { throw 'The paired MCP process exited before it was ready.' }
    $listener = @(Get-NetTCPConnection -State Listen -LocalAddress 127.0.0.1 -OwningProcess $server[0].Id -ErrorAction SilentlyContinue)
    if ($listener.Count -eq 1 -and (Test-Path $tokenFile)) { break }
    Start-Sleep -Milliseconds 200
}
if ($listener.Count -ne 1 -or -not (Test-Path $tokenFile)) { throw 'No verified loopback listener for the paired installation.' }
$port = $listener[0].LocalPort
Protect-File $tokenFile
$token = (Get-Content -Raw $tokenFile).Trim()

# 3. relay agent (dials out; restarts itself on network drops)
Get-Ours 'yugodo-relay-agent' | ForEach-Object { Stop-Process -Id $_.Id -Force }
$wss = ($relay -replace '^https://', 'wss://') + "/agent/$($s.user)"
Start-Process -FilePath $agentExe -WindowStyle Hidden -ArgumentList @('--relay', $wss, '--secret-file', "`"$secretFile`"", '--local', "http://127.0.0.1:$port/mcp/$token")

$url = $relay + $s.mcpPath
Write-Host ''
Write-Host '[Yugodo] 網頁版連線已開啟' -ForegroundColor Green
Write-Host "  連接器網址：$url"
Write-Host '  claude.ai：設定 → Connectors → Add custom connector，貼上網址，驗證選「不需要登入」。'
Write-Host '  chatgpt.com：設定 → Apps & Connectors → Advanced 開 Developer mode，再建立連接器貼上網址（No authentication）。'
Write-Host '  這個網址等於鑰匙，不要給別人；外流了就執行 web-chat.ps1 -Rotate 換新的。' -ForegroundColor Yellow
Write-Host '  關閉：web-chat.ps1 -Stop　　完全刪除：web-chat.ps1 -Revoke'
Write-Host ('YUGODO_WEBCHAT ' + (@{ ok = $true; url = $url } | ConvertTo-Json -Compress))
