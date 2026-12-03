# Yugodo one-line installer (the deterministic version of install.md).
#
# For people whose AI can only chat. The AI tells them to paste this into PowerShell:
#
#   irm https://raw.githubusercontent.com/HIIIOCG/Yugodo-Live/main/install.ps1 | iex
#
# Local test (this file is UTF-8 without BOM, made for `irm | iex`; Windows
# PowerShell 5.1 misreads it with -File, and a BOM breaks iex):
#
#   Get-Content -Raw -Encoding UTF8 .\install.ps1 | iex
#
# What it does, with no questions asked:
#   1. checks 64-bit Windows 10/11
#   2. downloads the release zip (+ .sha256) and checks it
#   3. unpacks into %LOCALAPPDATA%\Yugodo (keeps models\private, preferences)
#   4. copies the skill to ~\.claude\skills\yugodo and ~\.codex\skills\yugodo when those exist
#   5. `yugodo-mcp.exe register`: writes the MCP entry for Claude desktop,
#      Codex / ChatGPT desktop and Claude Code when installed (backs up first)
#   6. opens the window (start.ps1, no focus stealing) unless one from this
#      install is already open
#   7. prints a summary in Chinese and one line `YUGODO_RESULT {json}`
# Nothing needs administrator rights. It never closes a running Yugodo or AI app:
# when something is in the way it says what the user should do and stops.
#
# Settings (environment variables): YUGODO_PACKAGE (zip path or URL),
# YUGODO_HOME (install folder), YUGODO_MCP=0 (skip MCP), YUGODO_NO_OPEN=1
# (do not open the window), YUGODO_SKILL_DIR (one skill folder instead).
#
# Everything runs inside a script block and ends with `return`, never `exit`:
# under `iex`, exit would close the user's PowerShell window.

& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'   # Invoke-WebRequest is very slow with the progress bar in 5.1
    $releaseUrl = 'https://github.com/HIIIOCG/Yugodo-Live/releases/latest/download/Yugodo-windows-x64.zip'
    $result = [ordered]@{ ok = $false; home = $null; version = $null; mcp = @(); window = $null; skills = @(); notes = @() }

    function Say([string]$text) { Write-Host "[Yugodo] $text" }
    function Finish([string]$why) {
        if ($why) { $result.error = $why; Write-Host ''; Write-Host "[Yugodo] 沒有裝完：$why" -ForegroundColor Yellow }
        Write-Host ''
        Write-Host ('YUGODO_RESULT ' + ($result | ConvertTo-Json -Compress -Depth 6))
    }

    # 1. Environment ------------------------------------------------------------
    if (-not [Environment]::Is64BitOperatingSystem -or [Environment]::OSVersion.Version.Major -lt 10) {
        return Finish '目前只支援 64 位元的 Windows 10 或 11（Mac 版還在做）。'
    }
    $dest = if ($env:YUGODO_HOME) { $env:YUGODO_HOME } else { Join-Path $env:LOCALAPPDATA 'Yugodo' }
    $result.home = $dest
    Say "安裝位置：$dest"

    # Something from this install still running? Then the files cannot be replaced.
    # vrm-view: the window's file name in older packages.
    $busy = @(Get-Process yugodo, vrm-view, yugodo-mcp -ErrorAction SilentlyContinue |
        Where-Object { $_.Path -and $_.Path.StartsWith($dest, [StringComparison]::OrdinalIgnoreCase) })
    $windowRunning = [bool]($busy | Where-Object { $_.ProcessName -in 'yugodo', 'vrm-view' })

    # 2. Download and check -------------------------------------------------------
    $pkg = if ($env:YUGODO_PACKAGE) { $env:YUGODO_PACKAGE } else { $releaseUrl }
    $work = Join-Path $env:TEMP ('yugodo-install-' + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Force $work | Out-Null
    try {
        if ($pkg -match '^https?://') {
            [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
            $zip = Join-Path $work 'Yugodo-windows-x64.zip'
            Say '下載中（約 80 MB）…'
            try { Invoke-WebRequest -UseBasicParsing $pkg -OutFile $zip } catch {
                return Finish "下載失敗：$($_.Exception.Message)。請確認網路，或稍後再試。"
            }
            try { Invoke-WebRequest -UseBasicParsing "$pkg.sha256" -OutFile "$zip.sha256" } catch {
                return Finish '找不到安裝檔的檢查碼（.sha256），為了安全沒有安裝。'
            }
        } else {
            if (-not (Test-Path -LiteralPath $pkg)) { return Finish "找不到安裝檔：$pkg" }
            $zip = (Resolve-Path -LiteralPath $pkg).Path
        }
        $sha = "$zip.sha256"
        if (Test-Path -LiteralPath $sha) {
            $want = ((Get-Content -LiteralPath $sha -TotalCount 1) -split '\s+')[0].ToLower()
            $got = (Get-FileHash -Algorithm SHA256 -LiteralPath $zip).Hash.ToLower()
            if ($want -ne $got) { return Finish '安裝檔的檢查碼不對（檔案壞了或被換過），沒有安裝。請再試一次。' }
            Say '檢查碼正確'
        } else {
            $result.notes += 'no .sha256 next to the local package; not checked'
        }

        # 3. Unpack -------------------------------------------------------------------
        # The same build already installed (pasted twice)? Then nothing to replace,
        # even with the window open.
        $versionFile = Join-Path $dest 'VERSION.txt'
        $zipVersion = $null
        try {
            Add-Type -AssemblyName System.IO.Compression.FileSystem
            $archive = [IO.Compression.ZipFile]::OpenRead($zip)
            try {
                $entry = $archive.GetEntry('VERSION.txt')
                if ($entry) { $r = New-Object IO.StreamReader($entry.Open()); $zipVersion = $r.ReadToEnd(); $r.Close() }
            } finally { $archive.Dispose() }
        } catch {}
        $sameBuild = $zipVersion -and (Test-Path $versionFile) -and (Test-Path (Join-Path $dest 'yugodo-mcp.exe')) -and
            (((Get-Content -Raw $versionFile) -replace '\s+$', '') -eq ($zipVersion -replace '\s+$', ''))
        if ($windowRunning -and -not $sameBuild) {
            return Finish '舊版 Yugodo 視窗還開著。請在視窗裡按 Ctrl+S 存檔、關掉視窗，再貼一次同一行指令。'
        }
        foreach ($p in @($busy | Where-Object { $_.ProcessName -eq 'yugodo-mcp' })) {
            if ($sameBuild) { break }
            # An AI app is using the old MCP server. A running exe can be renamed
            # (not overwritten), so move it aside; the app keeps the old copy until restarted.
            $old = Join-Path $dest 'yugodo-mcp.exe'
            if (Test-Path $old) {
                $aside = "$old.old-$(Get-Date -Format 'yyyyMMddHHmmss')"
                try { Move-Item -LiteralPath $old -Destination $aside -Force; $result.notes += "old yugodo-mcp.exe moved to $aside" } catch {
                    return Finish '有 AI App 正在使用舊版的 Yugodo 連線程式。請完全結束 Claude／ChatGPT／Codex 等 App，再貼一次同一行指令。'
                }
            }
            break
        }
        if ($sameBuild) {
            Say '這個版本已經裝好了，不用重新解壓'
            $result.notes += 'same build already installed; not unpacked again'
        } else {
            New-Item -ItemType Directory -Force $dest | Out-Null
            try { Expand-Archive -LiteralPath $zip -DestinationPath $dest -Force } catch {
                return Finish "解壓縮失敗：$($_.Exception.Message)。如果有 Yugodo 視窗或 AI App 開著，請關掉後再貼一次。"
            }
            # Older packages named the window vrm-view.exe: remove it so only yugodo.exe is left.
            Remove-Item -LiteralPath (Join-Path $dest 'vrm-view.exe') -Force -ErrorAction SilentlyContinue
            Say '已解壓'
        }
        if (Test-Path $versionFile) { $result.version = [string](Get-Content $versionFile | Select-Object -Skip 1 -First 1) }
    } finally {
        Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
    }

    # 4. Skill ----------------------------------------------------------------------
    $skillDirs = if ($env:YUGODO_SKILL_DIR) { @($env:YUGODO_SKILL_DIR) } else {
        @('.claude', '.codex') | Where-Object { Test-Path (Join-Path $env:USERPROFILE $_) } |
            ForEach-Object { Join-Path $env:USERPROFILE "$_\skills\yugodo" }
    }
    foreach ($d in $skillDirs) {
        try {
            New-Item -ItemType Directory -Force $d | Out-Null
            Copy-Item (Join-Path $dest 'skill\*') $d -Recurse -Force
            $result.skills += $d
        } catch { $result.notes += "skill not copied to ${d}: $($_.Exception.Message)" }
    }

    # 5. MCP registration -------------------------------------------------------------
    $mcpExe = Join-Path $dest 'yugodo-mcp.exe'
    if ($env:YUGODO_MCP -ne '0' -and (Test-Path $mcpExe)) {
        Say '把 Yugodo 登記到電腦上的 AI App…'
        $out = & $mcpExe register | Out-String
        try {
            $reg = $out | ConvertFrom-Json
            $result.mcp = @($reg.apps | ForEach-Object { [ordered]@{ app = $_.app; status = $_.status; error = $_.error } })
        } catch { $result.notes += "register output not understood: $out" }
    }

    # 6. Window ---------------------------------------------------------------------
    $window = $null
    foreach ($port in 4191..4206) {
        try {
            $w = Invoke-RestMethod -UseBasicParsing -TimeoutSec 1 "http://127.0.0.1:$port/api/window"
            $proc = Get-Process -Id $w.pid -ErrorAction SilentlyContinue
            if ($proc -and $proc.Path -and $proc.Path.StartsWith($dest, [StringComparison]::OrdinalIgnoreCase)) { $window = [ordered]@{ port = $port; pid = $w.pid; model = $w.model; opened = $false }; break }
        } catch {}
    }
    if (-not $window -and $env:YUGODO_NO_OPEN -ne '1') {
        Say '開啟 Yugodo 視窗…'
        # Output to a file, not a pipe: the window process would inherit the pipe
        # and we would wait until the window closes.
        $startOut = Join-Path $env:TEMP ("yugodo-start-" + [guid]::NewGuid().ToString('N') + '.txt')
        $p = Start-Process powershell -ArgumentList '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', ('"' + (Join-Path $dest 'start.ps1') + '"') `
            -WindowStyle Hidden -PassThru -RedirectStandardOutput $startOut
        $p.WaitForExit()
        $line = Get-Content $startOut -ErrorAction SilentlyContinue | Where-Object { $_ -match '^\s*\{' } | Select-Object -Last 1
        Remove-Item $startOut -ErrorAction SilentlyContinue
        $s = $null; try { $s = $line | ConvertFrom-Json } catch {}
        if ($s -and $s.ok) {
            $window = [ordered]@{ port = $s.port; pid = $s.pid; model = $s.model; opened = $true }
        } else {
            $result.window = $s
            $why = if ($s -and $s.error) { $s.error } else { "start.ps1: $line" }
            return Finish "Yugodo 裝好了，但視窗沒有開起來（$why）。常見原因是顯示卡驅動太舊，請更新顯示卡驅動後，連按兩下 $dest\yugodo.exe。"
        }
    }
    $result.window = $window
    $result.ok = $true

    # 7. Summary ----------------------------------------------------------------------
    $names = @{ 'claude-desktop' = 'Claude 桌面 App'; 'codex' = 'Codex／ChatGPT 桌面 App'; 'claude-code' = 'Claude Code' }
    Write-Host ''
    Write-Host '[Yugodo] 安裝完成' -ForegroundColor Green
    Write-Host "  位置：$dest"
    if ($window) { Write-Host "  視窗：已開啟（埠 $($window.port)，角色 $($window.model)）" }
    $restart = @($result.mcp | Where-Object { $_.status -in 'added', 'updated' } | ForEach-Object { $names[$_.app] })
    $failed = @($result.mcp | Where-Object { $_.status -eq 'error' })
    if ($restart.Count) {
        Write-Host "  已登記到：$($restart -join '、')"
        Write-Host '  請把這些 App「完全結束」再重新打開（Claude 桌面 App 要從右下角系統匣按 Quit），' -ForegroundColor Cyan
        Write-Host '  然後開一個新的對話，直接說「把鏡頭拉近」「換成我的角色」就能操作 Yugodo。' -ForegroundColor Cyan
    } elseif (@($result.mcp | Where-Object { $_.status -eq 'unchanged' }).Count) {
        Write-Host '  AI App 的登記本來就是最新的，不用重開。'
    } elseif ($env:YUGODO_MCP -ne '0') {
        Write-Host '  沒有找到 Claude、ChatGPT、Codex 桌面 App 或 Claude Code，所以沒有登記。裝好其中一個後再貼一次這一行即可。'
    }
    foreach ($f in $failed) { Write-Host "  $($names[$f.app]) 登記失敗：$($f.error)" -ForegroundColor Yellow }
    Write-Host "  自己的角色檔（.vrm）放進：$dest\models\private\"
    Write-Host "  之後要再開：連按兩下 $dest\yugodo.exe"
    Write-Host '  直播軟體（OBS）：先加「視窗擷取」選 yugodo.exe 的視窗（虛擬攝影機輸出之後的版本會有）。'
    Finish $null
}
