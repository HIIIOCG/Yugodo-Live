# Lets an AI talk to a running yugodo window under its own name.
#
# The window then knows which AI (and which conversation) made each change:
# the undo history names the author, the 3D view shows a badge per AI with
# its last change, and its injected mouse is drawn as a cursor in its colour.
#
# Who you are is read from the environment, so you do not type it:
#   Claude Code: CLAUDE_CODE_SESSION_ID, CLAUDE_CODE_HOST_SESSION_ID,
#                AI_AGENT, CLAUDE_PID
#   any AI:      YUGODO_AGENT_NAME, YUGODO_AGENT_SESSION (when set)
# Account details (email, account ids) are never sent.
#
# Use (from prototype\yugodo):
#   powershell -ExecutionPolicy Bypass -File tools\yugodo-agent.ps1 join -Title "scene lights"
#   powershell -ExecutionPolicy Bypass -File tools\yugodo-agent.ps1 call -Path "/api/window/node?id=scene&param=yaw" -Body 30
#   powershell -ExecutionPolicy Bypass -File tools\yugodo-agent.ps1 call -Method GET -Path /api/window/history
#   powershell -ExecutionPolicy Bypass -File tools\yugodo-agent.ps1 list
#   powershell -ExecutionPolicy Bypass -File tools\yugodo-agent.ps1 leave
#
# "call" joins first when needed (and again when the window forgot the AI or
# was reopened), sends X-Agent, and prints the answer. -Method defaults to
# POST; -Body is JSON text, or -BodyFile a UTF-8 file holding it. (When
# this script is started with "powershell -File" from another shell, the
# double quotes inside -Body can be lost on the way; -BodyFile avoids that.) -Port picks a window when several are open
# (default: YUGODO_PORT, else the first window that answers: development
# builds 4250..4265 first, then test 4270..4285, then the release 4191..4206;
# see src/build_info.rs).
# The id is kept in %TEMP%\yugodo-agent\ per port and conversation.

param(
    [Parameter(Position = 0)]
    [ValidateSet('join', 'call', 'list', 'leave', 'whoami')]
    [string]$Action = 'join',
    [string]$Path,
    [string]$Method = 'POST',
    [string]$Body,
    [string]$BodyFile,
    [string]$Title,
    [string]$Name,
    [int]$Port = 0
)

$ErrorActionPreference = 'Stop'

function Find-Port {
    if ($Port -gt 0) { return $Port }
    if ($env:YUGODO_PORT) { return [int]$env:YUGODO_PORT }
    foreach ($p in @(4250..4265) + @(4270..4285) + @(4191..4206)) {
        try {
            $r = Invoke-WebRequest -UseBasicParsing -TimeoutSec 1 -Uri "http://127.0.0.1:$p/api/window"
            if ($r.StatusCode -eq 200) { return $p }
        } catch { }
    }
    throw 'no yugodo window answers on 127.0.0.1 (dev 4250..4265, test 4270..4285, release 4191..4206; open one with OPEN_VIEWER_WINDOWS.bat)'
}

function Get-Identity {
    $name = $Name
    if (-not $name) { $name = $env:YUGODO_AGENT_NAME }
    if (-not $name) {
        if ($env:CLAUDECODE -or $env:CLAUDE_CODE_SESSION_ID) { $name = 'Claude Code' }
        elseif ($env:CODEX_THREAD_ID -or $env:CODEX_SANDBOX -or $env:CODEX_HOME) { $name = 'Codex' }
        else { $name = 'AI' }
    }
    $session = $env:YUGODO_AGENT_SESSION
    if (-not $session) { $session = $env:CLAUDE_CODE_SESSION_ID }
    if (-not $session -and $name -eq 'Codex') { $session = $env:CODEX_THREAD_ID }
    $join = [ordered]@{ name = $name }
    if ($env:YUGODO_CHAT_URL) { $join.chat_url = $env:YUGODO_CHAT_URL }
    elseif ($name -eq 'Codex' -and $env:CODEX_THREAD_ID) {
        $join.chat_url = "codex://threads/$($env:CODEX_THREAD_ID)"
    }
    if ($env:AI_AGENT) { $join.agent = $env:AI_AGENT }
    if ($session) { $join.session = $session }
    if ($env:CLAUDE_CODE_HOST_SESSION_ID) { $join.host_session = $env:CLAUDE_CODE_HOST_SESSION_ID }
    if ($Title) { $join.title = $Title }
    $join.cwd = (Get-Location).Path
    if ($env:CLAUDE_PID) { $join.pid = [int]$env:CLAUDE_PID }
    return $join
}

function Send-Request([string]$method, [string]$url, [string]$text, [string]$agent) {
    $headers = @{}
    if ($agent) { $headers['X-Agent'] = $agent }
    $request = @{ UseBasicParsing = $true; Method = $method; Uri = $url; Headers = $headers; TimeoutSec = 30 }
    if ($text) {
        $request.Body = [Text.Encoding]::UTF8.GetBytes($text)
        $request.ContentType = 'application/json; charset=utf-8'
    }
    try {
        $r = Invoke-WebRequest @request
        $content = $r.Content
        if ($content -is [byte[]]) { $content = [Text.Encoding]::UTF8.GetString($content) }
        return @{ Status = [int]$r.StatusCode; Text = $content }
    } catch [System.Net.WebException] {
        $response = $_.Exception.Response
        if (-not $response) { throw }
        # Windows PowerShell has already read the error body into ErrorDetails.
        $text = if ($_.ErrorDetails) { $_.ErrorDetails.Message } else { '' }
        if (-not $text) {
            try {
                $reader = New-Object IO.StreamReader($response.GetResponseStream(), [Text.Encoding]::UTF8)
                $text = $reader.ReadToEnd()
            } catch { }
        }
        return @{ Status = [int]$response.StatusCode; Text = $text }
    }
}

$port = Find-Port
$base = "http://127.0.0.1:$port"
$identity = Get-Identity
$key = if ($identity.session) { $identity.session } else { 'no-session' }
$cacheDir = Join-Path $env:TEMP 'yugodo-agent'
$cache = Join-Path $cacheDir ("$port-" + ($key -replace '[^A-Za-z0-9_.-]', '_') + '.txt')

function Join-Window {
    $json = $identity | ConvertTo-Json -Compress
    $answer = Send-Request 'POST' "$base/api/agents/join" $json $null
    if ($answer.Status -ne 200) { throw "join failed ($($answer.Status)): $($answer.Text)" }
    $id = ($answer.Text | ConvertFrom-Json).id
    New-Item -ItemType Directory -Force $cacheDir | Out-Null
    [IO.File]::WriteAllText($cache, $id)
    return $id
}

function Get-AgentId {
    if (Test-Path $cache) {
        $id = ([IO.File]::ReadAllText($cache)).Trim()
        if ($id) { return $id }
    }
    return Join-Window
}

# Console output in UTF-8 so Chinese labels survive.
try { [Console]::OutputEncoding = [Text.Encoding]::UTF8 } catch { }

switch ($Action) {
    'join' {
        $id = Join-Window
        Write-Output "joined $base as $id ($($identity.name), session $key)"
    }
    'whoami' {
        Write-Output ($identity | ConvertTo-Json)
    }
    'list' {
        (Send-Request 'GET' "$base/api/agents" $null $null).Text
    }
    'leave' {
        if (Test-Path $cache) {
            $id = ([IO.File]::ReadAllText($cache)).Trim()
            $answer = Send-Request 'POST' "$base/api/agents/leave" $null $id
            Remove-Item $cache
            $answer.Text
        } else {
            Write-Output 'not joined'
        }
    }
    'call' {
        if (-not $Path) { throw 'call needs -Path, for example -Path /api/window/history' }
        if (-not $Path.StartsWith('/')) { $Path = '/' + $Path }
        if ($BodyFile) { $Body = [IO.File]::ReadAllText((Resolve-Path $BodyFile), [Text.Encoding]::UTF8) }
        $id = Get-AgentId
        $answer = Send-Request $Method.ToUpper() "$base$Path" $Body $id
        if ($answer.Status -eq 401) {
            # The window forgot this AI, or it is a new window: join again.
            $id = Join-Window
            $answer = Send-Request $Method.ToUpper() "$base$Path" $Body $id
        }
        $answer.Text
        if ($answer.Status -ge 400) { exit 1 }
    }
}
